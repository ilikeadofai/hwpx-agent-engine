//! Request/source-only verifier for object insertion and table deletion (0.4).
//!
//! Derives the expected bytes, media and manifest changes of the whole entry
//! from the pre-request XML and the request alone. It consumes no editor plan,
//! node id or node-set declaration and has no `hae-model` or `hae-edit`
//! dependency. The carrier paragraph and the deletion rules mirror
//! docs/decisions/report-object-creation-plan.md but are implemented
//! separately from the editor: a rule bug shared by both would still be caught
//! only by the Hancom gate.
use crate::{
    change, equation_insert, fail, hp, image_insert, table_insert, unsupported, Splice,
    VerifyOperation,
};
use hae_diag::{Limits, Result};
use hae_package::PackageState;
use hae_xml::{Item, XmlDoc};

/// Verifier-owned child-position remapping, used to follow requests that
/// address paragraphs moved by an earlier object step of the same batch.
#[derive(Debug, Clone, Default)]
pub(crate) struct Remap {
    scope: Vec<usize>,
    children: Vec<Option<usize>>,
}
impl Remap {
    /// Path after the change; `None` when the element was removed.
    pub(crate) fn map(&self, path: &[usize]) -> Option<Vec<usize>> {
        let n = self.scope.len();
        if path.len() <= n || path[..n] != self.scope[..] {
            return Some(path.to_vec());
        }
        let mut out = self.scope.clone();
        out.push(self.children.get(path[n]).copied().flatten()?);
        out.extend_from_slice(&path[n + 1..]);
        Some(out)
    }
}

pub(crate) struct Outcome {
    pub remap: Remap,
    /// Stable path of the paragraph that holds the new object: a new one, or
    /// the existing cell paragraph for `into`.
    pub holder: Option<Vec<usize>>,
    /// Element index of the paragraph whose cache must clear from its ordinal.
    pub anchor_el: usize,
    /// Stable path of the body table whose cell received the object.
    pub inside_table: Option<Vec<usize>>,
    /// Paragraph text appeared or vanished: `PrvText` is stale.
    pub text_changed: bool,
}

fn children(d: &XmlDoc, parent: usize) -> Vec<usize> {
    crate::logical_children(d, parent)
}

fn place(d: &XmlDoc, p: usize) -> Result<(Vec<usize>, usize, Vec<usize>)> {
    let parent = d
        .el(p)
        .parent
        .ok_or_else(|| unsupported("object has no structural parent"))?;
    let siblings = children(d, parent);
    let index = siblings
        .iter()
        .position(|&c| c == p)
        .ok_or_else(|| fail("target is not a child of its parent"))?;
    Ok((crate::stable_path(d, parent), index, siblings))
}

/// The body table holding cell `tc`, when an object may go inside that cell:
/// the table hangs on a section paragraph and the cell holds no table itself.
fn cell_table(d: &XmlDoc, tc: usize) -> Result<usize> {
    let mut table = None;
    for i in d.ancestors(tc) {
        let e = d.el(i);
        if hp(e, "tc") {
            return Err(unsupported("object target is a cell of a nested table"));
        }
        if hp(e, "tbl") && table.is_none() {
            table = Some(i);
        }
        if hp(e, "p") {
            if e.parent != Some(d.root()) {
                return Err(unsupported("object target table is outside the body"));
            }
            break;
        }
    }
    if d.descendants(tc).any(|i| hp(d.el(i), "tbl")) {
        return Err(unsupported("object target cell holds a nested table"));
    }
    table.ok_or_else(|| unsupported("object target cell has no table"))
}

/// Table of an anchor paragraph; `None` for a section paragraph. Every other
/// container is refused, and a new table never goes inside a cell.
fn anchor_table(d: &XmlDoc, p: usize, new_table: bool) -> Result<Option<usize>> {
    if !hp(d.el(p), "p") {
        return Err(unsupported("object anchor is not a paragraph"));
    }
    let parent = d.el(p).parent;
    if parent == Some(d.root()) {
        return Ok(None);
    }
    let cell = parent
        .filter(|&l| hp(d.el(l), "subList"))
        .and_then(|l| d.el(l).parent)
        .filter(|&c| hp(d.el(c), "tc") && !new_table)
        .ok_or_else(|| unsupported("object anchor is neither a section nor a cell paragraph"))?;
    cell_table(d, cell).map(Some)
}

/// The first run of the single paragraph of cell `tc`, which must show nothing:
/// the paragraph holds runs and layout caches only, the runs empty `t` only.
fn vacant_run(d: &XmlDoc, tc: usize) -> Result<(usize, usize)> {
    let taken = || fail("the cell does not consist of one empty paragraph");
    if !hp(d.el(tc), "tc") {
        return Err(fail("object target for \"into\" is not a cell"));
    }
    let lists = d.el(tc).children.iter().copied();
    let lists: Vec<usize> = lists.filter(|&c| hp(d.el(c), "subList")).collect();
    let [list] = lists[..] else {
        return Err(taken());
    };
    let [p] = d.el(list).children[..] else {
        return Err(taken());
    };
    if !hp(d.el(p), "p") {
        return Err(taken());
    }
    for i in std::iter::once(p).chain(d.descendants(p)) {
        let e = d.el(i);
        let parent = e.parent.map(|q| d.el(q).local.as_str());
        let expected = i == p
            || matches!(
                (parent, e.local.as_str()),
                (Some("p"), "run" | "linesegarray") | (Some("run"), "t")
            )
            || parent == Some("linesegarray");
        if !hp(e, e.local.as_str()) || !expected || (e.local == "t" && !e.items.is_empty()) {
            return Err(taken());
        }
        for item in &e.items {
            match item {
                Item::Element(_) => {}
                Item::Text { text, .. } if text.trim().is_empty() => {}
                _ if e.local == "linesegarray" || e.local == "lineseg" => {}
                _ => return Err(taken()),
            }
        }
    }
    let run = d.el(p).children.iter().copied();
    let mut runs = run.filter(|&c| hp(d.el(c), "run"));
    let run = runs
        .next()
        .ok_or_else(|| unsupported("the empty cell paragraph has no run"))?;
    // Removing an earlier cache would move the object within the paragraph.
    if d.el(p).children[0] != run {
        return Err(unsupported("a layout cache precedes the empty run"));
    }
    Ok((p, run))
}

/// New carrier paragraph bytes: the target's start tag without its `id`, the
/// first run's start tag verbatim, the object content instead of `hp:t`, then
/// the closing run and paragraph tags. Independent of the editor's copy.
fn carrier(d: &XmlDoc, p: usize, object: &[u8], shape: Option<&str>) -> Result<Vec<u8>> {
    if d.el(p).end.is_none() {
        return Err(unsupported("template paragraph is self-closing"));
    }
    let run = d
        .el(p)
        .children
        .iter()
        .copied()
        .find(|&c| hp(d.el(c), "run"))
        .ok_or_else(|| unsupported("template paragraph has no run"))?;
    if d.el(run).attr("charPrIDRef").is_none() {
        return Err(unsupported("template run has no charPrIDRef"));
    }
    let open = crate::paragraph_structure::opening(d, p, shape)?;
    let run_start = d.raw(d.el(run).start.clone()).to_vec();
    let mut out = open;
    if d.el(run).end.is_none() {
        // Self-closing run: reopen the start tag before the object content.
        out.extend_from_slice(&run_start[..run_start.len() - 2]);
        out.push(b'>');
        out.extend_from_slice(object);
        out.extend_from_slice(format!("</{}>", d.el(run).qname).as_bytes());
    } else {
        out.extend_from_slice(&run_start);
        out.extend_from_slice(object);
        out.extend_from_slice(format!("</{}>", d.el(run).qname).as_bytes());
    }
    out.extend_from_slice(format!("</{}>", d.el(p).qname).as_bytes());
    Ok(out)
}

fn insert(
    state: &mut PackageState,
    entry: &str,
    d: &XmlDoc,
    target: usize,
    op: &VerifyOperation,
    info: &hae_package::PackageInfo,
    limits: &Limits,
) -> Result<Outcome> {
    use crate::VerifyOperation as Op;
    let position = match op {
        Op::TableInsert { position, .. }
        | Op::EquationInsert { position, .. }
        | Op::ImageInsert { position, .. } => position.as_str(),
        _ => return Err(fail("not an object insert operation")),
    };
    let new_table = matches!(op, Op::TableInsert { .. });
    let into = position == "into" && !new_table;
    if position != "before" && position != "after" && !into {
        return Err(fail("position is not valid for this insert"));
    }
    let (table, vacant) = if into {
        let vacant = vacant_run(d, target)?;
        (Some(cell_table(d, target)?), Some(vacant))
    } else {
        (anchor_table(d, target, new_table)?, None)
    };
    // From here on `target` is the paragraph beside or inside which to insert.
    let target = vacant.map_or(target, |(p, _)| p);
    if position == "before"
        && std::iter::once(target)
            .chain(d.descendants(target))
            .any(|i| hp(d.el(i), "secPr"))
    {
        return Err(unsupported(
            "inserting before the paragraph that owns the section properties",
        ));
    }
    // Derived first: a styled table allocates further shapes after this one.
    // `into` creates no paragraph, so it needs no shape either.
    let shape = if into {
        None
    } else {
        crate::format::created_shape(state, info, d, target, false, limits)?
    };
    let object = match op {
        Op::TableInsert {
            rows,
            columns,
            width,
            row_height,
            cells,
            style,
            ..
        } => table_insert::build_styled(
            state,
            d,
            target,
            *rows,
            *columns,
            *width,
            *row_height,
            cells,
            style,
            limits,
        )?,
        Op::EquationInsert {
            script,
            width,
            height,
            ..
        } => equation_insert::build(state, d, target, script, *width, *height)?,
        Op::ImageInsert {
            bytes,
            width,
            height,
            ..
        } => image_insert::check(state, d, target, bytes, *width, *height, limits)?,
        _ => return Err(fail("not an object insert operation")),
    };
    let inside_table = table.map(|t| crate::stable_path(d, t));
    if let Some((p, run)) = vacant {
        return fill(state, entry, d, p, run, &object, inside_table);
    }
    let (scope, index, siblings) = place(d, target)?;
    let blob = carrier(d, target, &object, shape.as_deref())?;
    let at = if position == "before" {
        d.el(target).outer().start
    } else {
        d.el(target).outer().end
    };
    let cuts: Vec<Splice> = vec![(at..at, blob)];
    change(state, entry, d, cuts)?;
    let first = index + usize::from(position == "after");
    let children_map: Vec<Option<usize>> = (0..siblings.len())
        .map(|p| Some(if p >= first { p + 1 } else { p }))
        .collect();
    let mut first_new = scope.clone();
    first_new.push(first);
    Ok(Outcome {
        remap: Remap {
            scope,
            children: children_map,
        },
        holder: Some(first_new),
        anchor_el: target,
        inside_table,
        // An inserted object changes the textual preview even without `hp:t`.
        text_changed: true,
    })
}

/// Expected change for `into`: the object becomes the first child of `run`, the
/// first run of the empty paragraph `p`; everything else stays.
fn fill(
    state: &mut PackageState,
    entry: &str,
    d: &XmlDoc,
    p: usize,
    run: usize,
    object: &[u8],
    inside_table: Option<Vec<usize>>,
) -> Result<Outcome> {
    let element = d.raw(d.el(run).outer());
    let open = d.el(run).start.len();
    let filled = match d.el(run).end {
        Some(_) => [&element[..open], object, &element[open..]].concat(),
        None => {
            let tag = element
                .strip_suffix(b"/>")
                .ok_or_else(|| fail("empty run is not self-closing"))?;
            let end = format!("</{}>", d.el(run).qname);
            [tag, b">", object, end.as_bytes()].concat()
        }
    };
    // Layout caches are the only structural children an empty paragraph has.
    let old = children(d, p);
    let here = d.el(run).start.start;
    let map = old
        .iter()
        .enumerate()
        .map(|(i, &c)| Some(i + usize::from(d.el(c).start.start > here)))
        .collect();
    let scope = crate::stable_path(d, p);
    change(state, entry, d, vec![(d.el(run).outer(), filled)])?;
    Ok(Outcome {
        remap: Remap {
            scope: scope.clone(),
            children: map,
        },
        holder: Some(scope),
        anchor_el: p,
        inside_table,
        text_changed: true,
    })
}

fn delete(state: &mut PackageState, entry: &str, d: &XmlDoc, target: usize) -> Result<Outcome> {
    if !hp(d.el(target), "tbl") {
        return Err(fail("table.delete target is not a table"));
    }
    let carrier = d
        .ancestors(target)
        .find(|&i| hp(d.el(i), "p"))
        .ok_or_else(|| unsupported("table has no paragraph carrier"))?;
    if d.el(carrier).parent != Some(d.root()) {
        return Err(unsupported(
            "table deletion is supported only for a top-level carrier paragraph",
        ));
    }
    let siblings = children(d, carrier);
    let k = siblings
        .iter()
        .position(|&c| c == target)
        .ok_or_else(|| fail("table is not a structural child of its carrier"))?;
    let scope = crate::stable_path(d, carrier);
    // Old position -> new position: the removed child's slot closes up, so
    // later structural siblings of the carrier shift down by one.
    let children_map: Vec<Option<usize>> = (0..siblings.len())
        .map(|p| match p.cmp(&k) {
            std::cmp::Ordering::Less => Some(p),
            std::cmp::Ordering::Equal => None,
            std::cmp::Ordering::Greater => Some(p - 1),
        })
        .collect();
    change(state, entry, d, vec![(d.el(target).outer(), Vec::new())])?;
    Ok(Outcome {
        remap: Remap {
            scope,
            children: children_map,
        },
        holder: None,
        anchor_el: carrier,
        inside_table: None,
        // A removed table changes the textual preview even with no cell text.
        text_changed: true,
    })
}

pub(crate) fn check(
    state: &mut PackageState,
    entry: &str,
    d: &XmlDoc,
    target: usize,
    op: &VerifyOperation,
    info: &hae_package::PackageInfo,
    limits: &Limits,
) -> Result<Outcome> {
    match op {
        VerifyOperation::TableDelete { .. } => delete(state, entry, d, target),
        VerifyOperation::TableInsert { .. }
        | VerifyOperation::ImageInsert { .. }
        | VerifyOperation::EquationInsert { .. } => {
            insert(state, entry, d, target, op, info, limits)
        }
        _ => Err(fail("not an object structure operation")),
    }
}
