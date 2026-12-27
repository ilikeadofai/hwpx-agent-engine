//! Object insertion and table deletion (0.4 object creation).
//!
//! This is the shared integration layer for `table.insert`, `image.insert`,
//! `equation.insert` and `table.delete`
//! (docs/decisions/report-object-creation-plan.md). It owns the carrier
//! paragraph, the declared node change ([`ObjectRemap`]), the lineseg cache
//! policy, the resource/intent report and the PrvText staleness flag. The
//! object XML itself comes from the dedicated builders, which never see a
//! carrier, a splice plan or a node map.
//!
//! A table goes on a new top-level carrier paragraph only. A picture or an
//! equation may also go on a new carrier paragraph of a table cell, or `into`
//! the empty paragraph of a cell, which keeps its nodeId. Headers, footers,
//! notes and text boxes are refused with an explicit reason. `table.delete` removes only the requested
//! `hp:tbl` outer bytes, preserving the carrier paragraph, the section
//! properties, sibling content and every existing media entry.
use crate::paragraph_structure::{anchor_enclosing_table, page_break_free_shape, table_of};
use crate::table::{gate, hp, unsupported};
use crate::{
    equation_insert, image_insert, table_insert, CreatedNode, Draft, Intent, ObjectReport,
    ResourceChange,
};
use hae_diag::{Code, Diagnostic, EngineError, Result, Stage};
use hae_model::{
    identity_paths, structural_children, Kind, Node, NodeRemap, ObjectRemap, StructureDelta,
};
use hae_package::PackageState;
use hae_xml::XmlDoc;
use serde_json::json;
use std::{collections::BTreeSet, ops::Range};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Position {
    Before,
    After,
    /// Inside the empty paragraph of a cell.
    Into,
}

impl Position {
    fn parse(s: &str, into: bool) -> Result<Self> {
        match s {
            "before" => Ok(Self::Before),
            "after" => Ok(Self::After),
            "into" if into => Ok(Self::Into),
            _ => Err(EngineError::new(
                Code::InvalidRequest,
                Stage::Request,
                if into {
                    "position must be \"before\", \"after\" or \"into\""
                } else {
                    "position must be \"before\" or \"after\""
                },
            )),
        }
    }
    fn as_str(self) -> &'static str {
        match self {
            Self::Before => "before",
            Self::After => "after",
            Self::Into => "into",
        }
    }
}

/// Where an element sits among its container's structural children.
struct Place {
    scope: Vec<usize>,
    index: usize,
    children: Vec<usize>,
}

fn place(d: &XmlDoc, el: usize) -> Result<Place> {
    let parent = d.el(el).parent.ok_or_else(|| {
        unsupported(
            "object_scope_unsupported",
            "element has no structural parent",
        )
    })?;
    let children = structural_children(d, parent);
    let index = children.iter().position(|&c| c == el).ok_or_else(|| {
        unsupported(
            "object_scope_unsupported",
            "element is not a structural child of its container",
        )
    })?;
    Ok(Place {
        scope: hae_model::stable_path(d, parent),
        index,
        children,
    })
}

/// Insert `object` inside a new carrier paragraph cloned from `para`: the
/// target's start tag without its `id`, its first run's start tag verbatim, the
/// object content instead of `hp:t`, then the closing run and paragraph tags.
fn carrier(d: &XmlDoc, para: usize, object: &[u8], para_pr: Option<&str>) -> Result<Vec<u8>> {
    let tpl = |m: &str| unsupported("object_template_unsupported", m);
    if d.el(para).end.is_none() {
        return Err(tpl("template paragraph is self-closing"));
    }
    let run = d
        .el(para)
        .children
        .iter()
        .copied()
        .find(|&c| hp(d, c, "run"))
        .ok_or_else(|| tpl("template paragraph has no run"))?;
    if d.el(run).attr("charPrIDRef").is_none() {
        return Err(tpl("template run has no charPrIDRef"));
    }
    let open = crate::paragraph_structure::new_start_tag(d, para, para_pr);
    let run_start = d.raw(d.el(run).start.clone()).to_vec();
    let mut out = open;
    if d.el(run).end.is_none() {
        // Self-closing template run: drop the `/>` and reopen the start tag
        // before the object content (a bare `<run attrs` is not a start tag).
        out.extend_from_slice(&run_start[..run_start.len() - 2]);
        out.push(b'>');
        out.extend_from_slice(object);
        out.extend_from_slice(format!("</{}>", d.el(run).qname).as_bytes());
    } else {
        out.extend_from_slice(&run_start);
        out.extend_from_slice(object);
        out.extend_from_slice(format!("</{}>", d.el(run).qname).as_bytes());
    }
    out.extend_from_slice(format!("</{}>", d.el(para).qname).as_bytes());
    Ok(out)
}

/// Where one insert request goes, after every target-dependent refusal.
struct Spot {
    position: Position,
    /// The addressed node: the anchor paragraph, or the cell for `into`.
    target: Node,
    /// The anchor paragraph, or the existing empty paragraph for `into`.
    para: Node,
}

/// Resolve the target and run the shared capability gate plus the
/// position-dependent refusals that are not advertised (a `before` insert
/// cannot cross the section-properties owner).
fn spot(d: &Draft, command: &str, target: &str, position: &str) -> Result<Spot> {
    let position = Position::parse(position, command != "table.insert")?;
    let kind = match position {
        Position::Into => Kind::Cell,
        _ => Kind::Paragraph,
    };
    let node = d.node(target, Some(kind))?;
    if let Some(reason) = d.doc.object_insert_block_reason(command, &node) {
        let message = match reason.as_str() {
            "object_scope_unsupported" if command == "table.insert" => {
                "a table can be inserted only next to a top-level section paragraph; \
                 nested (table cell, note, text box) anchors are unsupported"
            }
            "object_scope_unsupported" => {
                "a picture or an equation can be inserted only next to a section paragraph or \
                 inside a cell of a body table; header, footer, note, text box and caption \
                 anchors are unsupported"
            }
            "nested_cell" => "inserting into a cell of a nested table is unsupported",
            "nested_table" => "inserting into a cell that holds a nested table is unsupported",
            "cell_single_empty_paragraph_required" => {
                "position \"into\" needs a cell whose only paragraph is empty; target one of \
                 the cell's paragraphs with \"before\" or \"after\" instead"
            }
            "cell_layout_cache_before_run" => {
                "the cell's empty paragraph has its layout cache before its run; target that \
                 paragraph with \"before\" or \"after\" instead"
            }
            "paragraph_template_unsupported" => {
                "the first run of the paragraph is missing or has no charPrIDRef"
            }
            r if r.starts_with("opaque_reference") => {
                "the cell's paragraph is locked: content the engine does not know refers to it"
            }
            _ => "target does not satisfy the advertised source preconditions",
        };
        let e = unsupported(&reason, message).with_target(target);
        return Err(if reason == "cell_single_empty_paragraph_required" {
            let count = d.doc.children(&node.id);
            let count = count.filter(|n| n.kind == Kind::Paragraph).count();
            e.with_detail(json!({"paragraphCount": count}))
        } else {
            e
        });
    }
    let para = match position {
        Position::Into => d
            .doc
            .empty_cell_paragraph(&node)
            .cloned()
            .ok_or_else(|| invariant("the empty cell paragraph has no node"))?,
        _ => node.clone(),
    };
    let xml = d.doc.doc_of(&node);
    if position == Position::Before
        && std::iter::once(node.el)
            .chain(xml.descendants(node.el))
            .any(|i| hp(xml, i, "secPr"))
    {
        return Err(unsupported(
            "object_before_section_property",
            "inserting before the paragraph that owns the section properties is unsupported",
        ));
    }
    Ok(Spot {
        position,
        target: node,
        para,
    })
}

fn invariant(message: &str) -> EngineError {
    EngineError::new(Code::StateInvariantError, Stage::Apply, message)
}

/// Warn when an object is wider than the inside of its cell. The request is
/// kept as it is: neither the object nor the cell is resized.
fn warn_if_wider_than_cell(d: &mut Draft, spot: &Spot, width: u32) {
    let xml = d.doc.doc_of(&spot.para);
    let up = |name: &str| xml.ancestors(spot.para.el).find(|&i| hp(xml, i, name));
    let (Some(cell), Some(table)) = (up("tc"), up("tbl")) else {
        return;
    };
    let value = |parent: usize, name: &str, attr: &str| {
        let el = xml.el(parent).children.iter().find(|&&c| hp(xml, c, name));
        el.and_then(|&c| xml.el(c).attr_value(attr)?.parse::<u32>().ok())
    };
    let Some(cell_width) = value(cell, "cellSz", "width").filter(|&w| w > 0) else {
        return;
    };
    let own = xml.el(cell).attr_value("hasMargin") == Some("1");
    let (owner, name) = if own {
        (cell, "cellMargin")
    } else {
        (table, "inMargin")
    };
    let left = value(owner, name, "left").unwrap_or(0);
    let right = value(owner, name, "right").unwrap_or(0);
    let available = cell_width.saturating_sub(left).saturating_sub(right);
    if width <= available {
        return;
    }
    let warning = Diagnostic::error(
        Code::ObjectWiderThanCell,
        Stage::Apply,
        format!(
            "the object is {width} HWPUNIT wide but the cell has room for {available}; \
             neither was resized"
        ),
    )
    .with_target(&spot.target.id)
    .with_detail(json!({
        "width": width,
        "availableWidth": available,
        "cellWidth": cell_width,
        "marginLeft": left,
        "marginRight": right,
        "marginSource": if own { "cell" } else { "table" },
    }));
    d.diags.push(warning);
}

/// The splice that puts `object` first in the first run of an empty paragraph,
/// and the structural position it gets there.
fn into_run(d: &XmlDoc, para: usize, object: Vec<u8>) -> Result<(Range<usize>, Vec<u8>, usize)> {
    let run = d.el(para).children.iter().copied();
    let run = run
        .clone()
        .find(|&c| hp(d, c, "run"))
        .ok_or_else(|| invariant("the empty cell paragraph has no run"))?;
    let start = d.el(run).start.clone();
    let index = structural_children(d, para)
        .iter()
        .filter(|&&c| d.el(c).start.start < start.start)
        .count();
    Ok(if d.el(run).end.is_some() {
        (start.end..start.end, object, index)
    } else {
        // Self-closing run: `/>` becomes `>`, the object and an end tag.
        let mut bytes = b">".to_vec();
        bytes.extend_from_slice(&object);
        bytes.extend_from_slice(format!("</{}>", d.el(run).qname).as_bytes());
        (start.end - 2..start.end, bytes, index)
    })
}

fn unauthorized_creation(path: &[usize], kind: Kind) -> EngineError {
    EngineError::new(
        Code::StateInvariantError,
        Stage::Apply,
        format!(
            "object insert declares an unauthorized {} at {:?}",
            kind.as_str(),
            path
        ),
    )
}

/// Shared carrier splice, declared node change, anchor and report for one
/// object insert. `state` may already carry a new media entry.
#[allow(clippy::too_many_arguments)]
fn insert_object(
    d: &mut Draft,
    command: &str,
    spot: &Spot,
    object_kind: Kind,
    object: Vec<u8>,
    state: PackageState,
    resources: Vec<ResourceChange>,
    para_pr: Option<String>,
) -> Result<()> {
    let (node, position) = (&spot.para, spot.position);
    let xml = d.doc.doc_of(node).clone();
    // The container whose children move, the new child's position in it, and
    // the number of children it had.
    let (cut, scope, first, count) = if position == Position::Into {
        let (range, bytes, index) = into_run(&xml, node.el, object)?;
        let count = structural_children(&xml, node.el).len();
        let scope = hae_model::stable_path(&xml, node.el);
        ((range, bytes), scope, index, count)
    } else {
        let place = place(&xml, node.el)?;
        let blob = carrier(&xml, node.el, &object, para_pr.as_deref())?;
        let at = match position {
            Position::Before => xml.el(node.el).outer().start,
            _ => xml.el(node.el).outer().end,
        };
        let first = place.index + usize::from(position == Position::After);
        ((at..at, blob), place.scope, first, place.children.len())
    };
    let children: Vec<Option<usize>> = (0..count)
        .map(|p| Some(if p >= first { p + 1 } else { p }))
        .collect();
    let new = xml.splice(vec![cut], d.opts())?;
    // Declare exactly the new identity elements: everything in the spliced
    // entry that an old node does not map onto.
    let mut change = ObjectRemap {
        entry: node.entry.clone(),
        scope: scope.clone(),
        children,
        created: Vec::new(),
        removed: Vec::new(),
    };
    let mut paths = hae_model::SectionPaths::new(&d.doc);
    let expected: BTreeSet<Vec<usize>> = d
        .doc
        .nodes
        .iter()
        .filter(|n| n.entry == node.entry)
        .filter_map(|n| change.map(&paths.of(n)))
        .collect();
    // The declaration must not widen the model gate. The only new identity
    // elements allowed are the carrier paragraph (none for `into`, which reuses
    // one), exactly one object of the declared kind directly below it, and —
    // for a table only — the cells and their paragraphs below that root table. A nested picture/equation, a
    // second object, a section or an opaque element is an internal invariant
    // failure, never an authorized creation.
    let into = position == Position::Into;
    let mut carrier_path = scope.clone();
    if !into {
        carrier_path.push(first);
    }
    let depth = carrier_path.len();
    let table_nesting = object_kind == Kind::Table;
    let mut created: Vec<(Vec<usize>, Kind)> = Vec::new();
    let mut objects = 0usize;
    for (path, kind) in identity_paths(&new) {
        if expected.contains(&path) {
            continue;
        }
        if !path.starts_with(&carrier_path) {
            return Err(unauthorized_creation(&path, kind));
        }
        let is_carrier = !into && path.len() == depth && kind == Kind::Paragraph;
        let is_object = path.len() == depth + 1 && kind == object_kind;
        if is_carrier {
            // The carrier paragraph itself.
        } else if is_object {
            objects += 1;
        } else if table_nesting
            && path.len() > depth + 1
            && matches!(kind, Kind::Cell | Kind::Paragraph)
        {
            // Cells and their paragraphs live below the one root table.
        } else {
            return Err(unauthorized_creation(&path, kind));
        }
        created.push((path, kind));
    }
    if objects != 1 {
        return Err(EngineError::new(
            Code::StateInvariantError,
            Stage::Apply,
            "object insert did not declare exactly one carrier object",
        ));
    }
    change.created = created;
    let in_table = table_of(d, node);
    if in_table.is_none() {
        d.anchor(node);
    }
    let delta =
        d.commit_node_change_state(&node.entry, &new, state, &NodeRemap::Objects(change))?;
    if let Some(table) = in_table {
        // The cell can grow: same cache rule as a new cell paragraph.
        anchor_enclosing_table(d, &table)?;
    }
    let mut changed = vec![spot.target.id.clone()];
    if into {
        changed.push(node.id.clone());
    }
    // An inserted object changes the textual preview even when it holds no
    // `hp:t` (its presence moves text), so PrvText is reported stale.
    report(
        d,
        command,
        node,
        Some(position),
        delta,
        changed,
        scope,
        resources,
        true,
    );
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn report(
    d: &mut Draft,
    command: &str,
    node: &Node,
    position: Option<Position>,
    delta: StructureDelta,
    extra_changed: Vec<String>,
    scope: Vec<usize>,
    resources: Vec<ResourceChange>,
    text_changed: bool,
) {
    if let Some(a) = d.anchors.get_mut(&node.entry) {
        a.1.retain(|id| !delta.removed.contains(id));
    }
    let created: Vec<CreatedNode> = delta
        .created
        .iter()
        .filter_map(|id| d.doc.node(id))
        .map(|n| {
            let addr = (n.kind == Kind::Cell).then(|| d.doc.cell_addr(n)).flatten();
            CreatedNode {
                node_id: n.id.clone(),
                kind: n.kind.as_str(),
                row: addr.as_ref().map(|a| a.row as usize),
                col: addr.as_ref().map(|a| a.col as usize),
            }
        })
        .collect();
    d.changed.extend(delta.created.iter().cloned());
    d.changed.extend(delta.removed.iter().cloned());
    d.changed.extend(extra_changed);
    d.resources.extend(resources);
    // New object XML (with any cell text) has no PrvText line to edit.
    d.prv_extra |= text_changed;
    d.objects.push(ObjectReport {
        command: command.into(),
        entry: node.entry.clone(),
        position: position.map(Position::as_str),
        carrier: (position == Some(Position::Into)).then(|| node.id.clone()),
        created,
        removed: delta.removed,
    });
    d.intents.push(Intent::ObjectStructure {
        command: command.into(),
        entry: node.entry.clone(),
        path: scope,
        position: position.map(|p| p.as_str().to_string()),
    });
}

/// `table.insert`: one rectangular table on a new carrier paragraph.
#[allow(clippy::too_many_arguments)]
pub(crate) fn insert_table(
    d: &mut Draft,
    command: &str,
    target: &str,
    position: &str,
    rows: u32,
    columns: u32,
    width: u32,
    row_height: u32,
    cells: &[Vec<String>],
    style: &table_insert::TableStyle,
) -> Result<()> {
    let spot = spot(d, command, target, position)?;
    let node = &spot.para;
    let xml = d.doc.doc_of(node).clone();
    // Before anything that reads or clones the package state.
    let para_pr = page_break_free_shape(d, &xml, node.el)?;
    let built = table_insert::build_styled(
        &d.doc.state,
        &xml,
        node.el,
        rows,
        columns,
        width,
        row_height,
        cells,
        style,
    )?;
    let resources = built.resources();
    if let Some(plan) = built.header {
        if !plan.is_empty() {
            d.splice_entry(&plan.entry, plan.cuts)?;
        }
    }
    insert_object(
        d,
        command,
        &spot,
        Kind::Table,
        built.bytes,
        d.doc.state.clone(),
        resources,
        para_pr,
    )
}

/// `equation.insert`: one native equation on a new carrier paragraph or `into`
/// an empty cell.
#[allow(clippy::too_many_arguments)]
pub(crate) fn insert_equation(
    d: &mut Draft,
    command: &str,
    target: &str,
    position: &str,
    script: &str,
    width: u32,
    height: u32,
) -> Result<()> {
    let spot = spot(d, command, target, position)?;
    let node = &spot.para;
    let xml = d.doc.doc_of(node).clone();
    let para_pr = match spot.position {
        // The existing paragraph keeps its own shape.
        Position::Into => None,
        _ => page_break_free_shape(d, &xml, node.el)?,
    };
    let object = equation_insert::build(&d.doc.state, &xml, node.el, script, width, height)?;
    // A font-command prefix is a warning about how the native script lexer
    // will read the token; it never rewrites or rejects the request. Pushing
    // it only after the object was built keeps a rejected insert error-only.
    d.diags.extend(crate::equation_script::diagnostics(script));
    warn_if_wider_than_cell(d, &spot, width);
    insert_object(
        d,
        command,
        &spot,
        Kind::Equation,
        object,
        d.doc.state.clone(),
        Vec::new(),
        para_pr,
    )
}

/// `image.insert`: one picture on a new carrier paragraph or `into` an empty
/// cell, plus a new media entry and manifest item (existing media is never modified).
pub(crate) fn insert_image(
    d: &mut Draft,
    command: &str,
    target: &str,
    position: &str,
    image: &crate::ImageBytes,
    width: u32,
    height: u32,
) -> Result<()> {
    let spot = spot(d, command, target, position)?;
    let node = &spot.para;
    let xml = d.doc.doc_of(node).clone();
    let para_pr = match spot.position {
        // The existing paragraph keeps its own shape.
        Position::Into => None,
        _ => page_break_free_shape(d, &xml, node.el)?,
    };
    let mut state = d.doc.state.clone();
    let object = image_insert::prepare(
        &mut state,
        &xml,
        node.el,
        image,
        width,
        height,
        &d.doc.limits,
    )?;
    warn_if_wider_than_cell(d, &spot, width);
    let mut resources = Vec::new();
    if let Some(id) = binary_item_id(&object) {
        resources.push(ResourceChange {
            kind: "media",
            resource_id: id.clone(),
            action: "added",
        });
        resources.push(ResourceChange {
            kind: "media",
            resource_id: id,
            action: "referenced",
        });
    }
    insert_object(
        d,
        command,
        &spot,
        Kind::Picture,
        object,
        state,
        resources,
        para_pr,
    )
}

/// The `hc:img/@binaryItemIDRef` of a freshly built `hp:pic` element.
fn binary_item_id(object: &[u8]) -> Option<String> {
    let doc = XmlDoc::parse(object.to_vec()).ok()?;
    let id = doc
        .iter()
        .find(|(_, e)| e.local == "img")
        .and_then(|(_, e)| e.attr_value("binaryItemIDRef"))
        .map(str::to_string);
    id
}

/// `table.delete`: remove only the requested table's XML subtree.
pub(crate) fn delete_table(d: &mut Draft, command: &str, target: &str) -> Result<()> {
    let node = d.node(target, Some(Kind::Table))?;
    gate(d.doc.object_delete_block_reason(command, &node))?;
    let xml = d.doc.doc_of(&node).clone();
    let carrier_el = xml
        .ancestors(node.el)
        .find(|&i| hp(&xml, i, "p"))
        .ok_or_else(|| {
            unsupported(
                "object_delete_scope_unsupported",
                "table has no paragraph carrier",
            )
        })?;
    if xml.el(carrier_el).parent != Some(xml.root()) {
        return Err(unsupported(
            "object_delete_nested_unsupported",
            "deleting a table nested inside a cell is unsupported because its node map is unsafe",
        ));
    }
    let carrier_node = d
        .doc
        .nodes
        .iter()
        .find(|n| n.entry == node.entry && n.el == carrier_el)
        .cloned()
        .ok_or_else(|| {
            EngineError::new(
                Code::StateInvariantError,
                Stage::Apply,
                "table carrier has no node",
            )
        })?;
    let inside = structural_children(&xml, carrier_el);
    let k = inside.iter().position(|&c| c == node.el).ok_or_else(|| {
        unsupported(
            "object_delete_scope_unsupported",
            "table is not a structural child of its carrier paragraph",
        )
    })?;
    let scope = hae_model::stable_path(&xml, carrier_el);
    // Old position -> new position: the removed child's slot is gone, so every
    // later structural sibling of the carrier shifts down by one.
    let children: Vec<Option<usize>> = (0..inside.len())
        .map(|p| match p.cmp(&k) {
            std::cmp::Ordering::Less => Some(p),
            std::cmp::Ordering::Equal => None,
            std::cmp::Ordering::Greater => Some(p - 1),
        })
        .collect();
    let removed_root = hae_model::stable_path(&xml, node.el);
    let new = xml.splice(vec![(xml.el(node.el).outer(), Vec::new())], d.opts())?;
    let change = NodeRemap::Objects(ObjectRemap {
        entry: node.entry.clone(),
        scope: scope.clone(),
        children,
        created: Vec::new(),
        removed: vec![removed_root],
    });
    d.anchor(&carrier_node);
    let state = d.doc.state.clone();
    let delta = d.commit_node_change_state(&node.entry, &new, state, &change)?;
    report(
        d,
        command,
        &carrier_node,
        None,
        delta,
        Vec::new(),
        scope,
        Vec::new(),
        true,
    );
    Ok(())
}
