//! Requests whose target is an element an earlier request of the list creates.
//!
//! Such an element has no address in the pre-edit package, so the request names
//! the creating operation and a selector. This module derives the address from
//! the gate's OWN expected bytes right after that operation, then follows it
//! through the remappings of every later structure step. It never sees an
//! editor node id, report or path.
use crate::{fail, hp, logical_children, stable_at, unsupported, Remaps, VerifyOperation};
use hae_diag::Result;
use hae_xml::XmlDoc;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// Which element of the creating operation is meant. Indexes are 0-based and
/// name the element as it was created; later structure changes do not
/// renumber it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub enum CreatedSelector {
    Paragraph(usize),
    Table,
    Equation,
    Picture,
    Carrier,
    Cell {
        row: usize,
        column: usize,
    },
    CellParagraph {
        row: usize,
        column: usize,
        index: usize,
    },
}

/// Address of one target field of an operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CreatedTarget {
    /// 0 for `target`/`scope`; the array index for `paragraph.setStyle`.
    pub field: usize,
    /// 0-based index of the creating operation in the same request list.
    pub step: usize,
    pub selector: CreatedSelector,
}

fn creates(op: &VerifyOperation, selector: CreatedSelector) -> bool {
    use CreatedSelector as S;
    match op {
        VerifyOperation::ParagraphInsert { count, .. } => {
            matches!(selector, S::Paragraph(i) if i < *count)
        }
        VerifyOperation::EquationInsert { .. } => matches!(selector, S::Equation | S::Carrier),
        VerifyOperation::ImageInsert { .. } => matches!(selector, S::Picture | S::Carrier),
        VerifyOperation::TableInsert { rows, columns, .. } => match selector {
            S::Table | S::Carrier => true,
            S::Cell { row, column } => row < *rows as usize && column < *columns as usize,
            S::CellParagraph { row, column, index } => {
                row < *rows as usize && column < *columns as usize && index == 0
            }
            _ => false,
        },
        _ => false,
    }
}

/// Stable path of `selector`, given the first new paragraph (for an object put
/// `into` a cell: the paragraph that received it) in the expected document
/// right after the creating operation.
fn locate(doc: &XmlDoc, first: &[usize], selector: CreatedSelector) -> Result<Vec<usize>> {
    use CreatedSelector as S;
    let nth = |path: &mut Vec<usize>, name: &str, n: usize| -> Result<()> {
        let parent = stable_at(doc, path)?;
        let at = logical_children(doc, parent)
            .iter()
            .enumerate()
            .filter(|(_, &c)| hp(doc.el(c), name))
            .map(|(i, _)| i)
            .nth(n)
            .ok_or_else(|| fail(format!("created element has no {name} {n}")))?;
        path.push(at);
        Ok(())
    };
    let mut path = first.to_vec();
    match selector {
        S::Paragraph(i) => {
            *path
                .last_mut()
                .ok_or_else(|| fail("created path is empty"))? += i;
        }
        S::Carrier => {}
        S::Table => nth(&mut path, "tbl", 0)?,
        S::Equation => nth(&mut path, "equation", 0)?,
        S::Picture => nth(&mut path, "pic", 0)?,
        S::Cell { row, column } | S::CellParagraph { row, column, .. } => {
            nth(&mut path, "tbl", 0)?;
            nth(&mut path, "tr", row)?;
            nth(&mut path, "tc", column)?;
            if let S::CellParagraph { index, .. } = selector {
                nth(&mut path, "subList", 0)?;
                nth(&mut path, "p", index)?;
            }
        }
    }
    if matches!(selector, S::Paragraph(_) | S::Carrier) && !hp(doc.el(stable_at(doc, &path)?), "p")
    {
        return Err(fail("created paragraph is missing"));
    }
    Ok(path)
}

/// The request list with its created-element addresses checked up front.
pub(crate) struct Requests<'a> {
    ops: Vec<(&'a VerifyOperation, &'a [CreatedTarget])>,
    /// Section entry of each inserting operation.
    homes: Vec<Option<&'a str>>,
    wanted: BTreeMap<usize, BTreeSet<CreatedSelector>>,
    /// Path right after the creation and the number of remappings before it.
    found: BTreeMap<(usize, CreatedSelector), (Vec<usize>, usize)>,
}

impl<'a> Requests<'a> {
    pub(crate) fn new(requests: &'a [VerifyOperation]) -> Result<Self> {
        let mut this = Self {
            ops: Vec::with_capacity(requests.len()),
            homes: Vec::with_capacity(requests.len()),
            wanted: BTreeMap::new(),
            found: BTreeMap::new(),
        };
        for (i, request) in requests.iter().enumerate() {
            let (op, created): (&VerifyOperation, &[CreatedTarget]) = match request {
                VerifyOperation::OnCreated { targets, operation } => (operation, targets),
                op => (op, &[]),
            };
            if created.is_empty() && matches!(request, VerifyOperation::OnCreated { .. }) {
                return Err(unsupported("created-element request without a target"));
            }
            let section_scoped = matches!(
                op,
                VerifyOperation::HeaderSetText { .. }
                    | VerifyOperation::SectionSetPage { .. }
                    | VerifyOperation::SectionSetPageNumbering { .. }
                    | VerifyOperation::SectionSetVisibility { .. }
            );
            if section_scoped && !created.is_empty() {
                return Err(unsupported("no operation creates a section"));
            }
            let fields = op.addresses();
            if created.windows(2).any(|t| t[0].field >= t[1].field) {
                return Err(fail("created-element targets must follow field order"));
            }
            for t in created {
                let (entry, path) = fields
                    .get(t.field)
                    .ok_or_else(|| unsupported("operation cannot address a created element"))?;
                if !entry.is_empty() || !path.is_empty() {
                    return Err(fail("target has two addresses"));
                }
                if t.step >= i {
                    return Err(fail("a target must be created by an earlier operation"));
                }
                if !creates(this.ops[t.step].0, t.selector) {
                    return Err(fail(format!(
                        "operation {} does not create the named element",
                        t.step
                    )));
                }
                this.wanted.entry(t.step).or_default().insert(t.selector);
            }
            let home = match op {
                VerifyOperation::ParagraphInsert { entry, .. }
                | VerifyOperation::TableInsert { entry, .. }
                | VerifyOperation::EquationInsert { entry, .. }
                | VerifyOperation::ImageInsert { entry, .. } => {
                    Some(match created.iter().find(|t| t.field == 0) {
                        Some(t) => {
                            this.homes[t.step].ok_or_else(|| fail("creating step is unknown"))?
                        }
                        None => entry.as_str(),
                    })
                }
                _ => None,
            };
            this.ops.push((op, created));
            this.homes.push(home);
        }
        Ok(this)
    }

    /// The operation itself, without its created-element addresses.
    pub(crate) fn op(&self, i: usize) -> &'a VerifyOperation {
        self.ops[i].0
    }

    pub(crate) fn len(&self) -> usize {
        self.ops.len()
    }

    pub(crate) fn created(&self, i: usize, field: usize) -> Option<&'a CreatedTarget> {
        let targets = self.ops[i].1;
        let at = targets.binary_search_by_key(&field, |t| t.field).ok()?;
        targets.get(at)
    }

    pub(crate) fn on_created(&self, i: usize) -> bool {
        !self.ops[i].1.is_empty()
    }

    /// Section entry of a target field; `literal` when it has a plain address.
    pub(crate) fn entry(&self, i: usize, field: usize, literal: &'a str) -> &'a str {
        self.created(i, field)
            .and_then(|t| self.homes[t.step])
            .unwrap_or(literal)
    }

    /// Whether operation `i` can change `entry`.
    pub(crate) fn touches(&self, i: usize, entry: &str) -> bool {
        match self.op(i) {
            VerifyOperation::TextReplaceAll { scope: None, .. }
            | VerifyOperation::FormFill { scope: None, .. } => true,
            op => op
                .addresses()
                .iter()
                .enumerate()
                .any(|(field, (e, _))| self.entry(i, field, e) == entry),
        }
    }

    pub(crate) fn wanted(&self, i: usize) -> bool {
        self.wanted.contains_key(&i)
    }

    /// Remember the elements of operation `i` that later operations address.
    /// `doc` is the expected document after it; `remaps` includes its own.
    pub(crate) fn record(
        &mut self,
        i: usize,
        doc: &XmlDoc,
        first: &[usize],
        remaps: &Remaps,
    ) -> Result<()> {
        for &selector in self.wanted.get(&i).into_iter().flatten() {
            let path = locate(doc, first, selector)?;
            self.found.insert((i, selector), (path, remaps.len()));
        }
        Ok(())
    }

    /// Current stable path of a created element.
    pub(crate) fn path(&self, t: &CreatedTarget, remaps: &Remaps) -> Result<Vec<usize>> {
        let (path, from) = self
            .found
            .get(&(t.step, t.selector))
            .ok_or_else(|| fail("created element was never derived"))?;
        let entry = self.homes[t.step].ok_or_else(|| fail("creating step is unknown"))?;
        crate::follow(&remaps[*from..], entry, path.clone())
    }
}
