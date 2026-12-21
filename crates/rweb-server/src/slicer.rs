//! The slicer: what one route (or one server stub) needs of the client source.
//!
//! A route's slice is the closure of its page (`docs/SERVER.md` gives the rules) over the
//! client source, taken a whole top-level item at a time: reaching anything inside an item (a
//! function in an inline module) brings the whole client item, and so everything it names. Each
//! module of the slice lists the items the route needs in source order; a `use` declaration
//! keeps only the bindings the slice needs, so a slice never names an item it lacks. Modules
//! are listed by name.
//!
//! Every item is printed in one normalized form and named by the BLAKE3 hash of that text. The
//! symbol table holds exactly the items of the client source and of the slices: nothing else
//! can be fetched by hash.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use rweb_protocol::hash::SymbolHash;

use crate::diag::{BuildError, Diagnostic, Stage};
use crate::graph::{NodeId, NodeKind};
use crate::projector::{self, Projection, client_module_name, normalize};

/// One module of a slice: its name as clients know it and its items' hashes in order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SliceModule {
    /// The module name (`orders`, `crate` for the crate root).
    pub name: String,
    /// Its items, in source order.
    pub items: Vec<SymbolHash>,
}

/// What a route (or a server stub) needs: its modules in name order.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Slice {
    /// The modules.
    pub modules: Vec<SliceModule>,
}

impl Slice {
    /// Every item hash, in manifest order, without repeats.
    pub fn hashes(&self) -> Vec<SymbolHash> {
        let mut seen = BTreeSet::new();
        self.modules
            .iter()
            .flat_map(|m| &m.items)
            .filter(|h| seen.insert(**h))
            .copied()
            .collect()
    }
}

/// Item sources by hash.
pub(crate) type Symbols = BTreeMap<SymbolHash, Arc<str>>;

/// Adds an item's normalized source to the table; its hash.
fn register(symbols: &mut Symbols, item: &syn::Item) -> SymbolHash {
    let text = normalize(item);
    let hash = SymbolHash::of(text.as_bytes());
    symbols.entry(hash).or_insert_with(|| Arc::from(text));
    hash
}

/// The whole client source, module by module, registering every item.
pub(crate) fn client_modules(p: &Projection, symbols: &mut Symbols) -> Vec<SliceModule> {
    let mut modules: BTreeMap<String, Vec<SymbolHash>> = BTreeMap::new();
    for (unit, item) in p.model.units.iter().zip(&p.items) {
        let name = client_module_name(&p.model.files[unit.file].module);
        let list = modules.entry(name).or_default();
        if let Some(item) = item {
            list.push(register(symbols, item));
        }
    }
    modules
        .into_iter()
        .filter(|(_, items)| !items.is_empty())
        .map(|(name, items)| SliceModule { name, items })
        .collect()
}

/// The slice of everything `roots` reach.
pub(crate) fn slice(
    p: &Projection,
    roots: &[NodeId],
    symbols: &mut Symbols,
) -> Result<Slice, BuildError> {
    slice_with_reach(p, roots, symbols).map(|(slice, _)| slice)
}

/// [`slice`], and every node the slice reaches (what decides which server functions a page
/// may call: those whose stub it reaches).
pub(crate) fn slice_with_reach(
    p: &Projection,
    roots: &[NodeId],
    symbols: &mut Symbols,
) -> Result<(Slice, BTreeSet<NodeId>), BuildError> {
    let graph = &p.model.graph;
    let mut roots: Vec<NodeId> = roots.to_vec();
    let (reach, units) = loop {
        let reach = graph.closure(&roots).map_err(|leaks| {
            BuildError::new(
                Stage::Slice,
                leaks
                    .iter()
                    .map(|l| {
                        Diagnostic::new(
                            l.at.clone(),
                            format!(
                                "a route's slice reaches {}, which the client source does not have",
                                l.what
                            ),
                        )
                    })
                    .collect(),
            )
        })?;
        let units: BTreeSet<usize> = reach
            .iter()
            .filter(|id| !matches!(graph.nodes[**id].kind, NodeKind::Use))
            .map(|id| graph.nodes[*id].unit)
            .collect();
        // A top-level item is all or nothing: bring everything clients see of it.
        let extra: Vec<NodeId> = p
            .reach
            .iter()
            .filter(|id| units.contains(&graph.nodes[**id].unit) && !reach.contains(id))
            .copied()
            .collect();
        if extra.is_empty() {
            break (reach, units);
        }
        roots.extend(extra);
    };
    let modules_needed: BTreeSet<usize> = units.iter().map(|u| p.model.units[*u].file).collect();
    let mut modules: BTreeMap<String, Vec<SymbolHash>> = BTreeMap::new();
    let mut diags = Vec::new();
    for (index, (unit, item)) in p.model.units.iter().zip(&p.items).enumerate() {
        if !modules_needed.contains(&unit.file) {
            continue;
        }
        let name = client_module_name(&p.model.files[unit.file].module);
        let entry = modules.entry(name).or_default();
        if units.contains(&index) {
            match item {
                Some(item) => entry.push(register(symbols, item)),
                None => diags.push(Diagnostic::new(
                    graph.nodes[reach
                        .iter()
                        .copied()
                        .find(|id| graph.nodes[*id].unit == index)
                        .unwrap_or_default()]
                    .at
                    .clone(),
                    "a route reaches an item the client source does not have",
                )),
            }
        } else if item.is_some()
            && let Some(item) = projector::emit_use(&p.model, &reach, unit, &mut diags)
        {
            entry.push(register(symbols, &item));
        }
    }
    if !diags.is_empty() {
        return Err(BuildError::new(Stage::Slice, diags));
    }
    let slice = Slice {
        modules: modules
            .into_iter()
            .filter(|(_, items)| !items.is_empty())
            .map(|(name, items)| SliceModule { name, items })
            .collect(),
    };
    Ok((slice, reach.into_iter().collect()))
}
