//! Pure derived-read caches for the loaded graph model.
//!
//! Every cache slot is keyed by the state facets that can change its answer
//! (active-model revision, graph-affecting settings, expansion and history
//! auto-expansion revisions, selection, search and filters). The slots store
//! `Rc` values so steady view calls share the computed sets/orders/adjacency
//! instead of rebuilding them per frame. No UI types live here.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use crate::app_state::Filters;
use crate::expansion::ExpansionState;
use crate::model::Model;
use crate::selection::Selection;
use crate::settings::GroupLayout;

/// Read-only access to the graph cache cell (kept out of `app_state.rs` so the
/// plain-data source guard never sees element-builder spellings there).
pub(crate) fn read_cache<R>(cell: &RefCell<GraphCache>, f: impl FnOnce(&GraphCache) -> R) -> R {
    f(&cell.borrow())
}

/// Mutable access to the graph cache cell.
pub(crate) fn write_cache<R>(
    cell: &RefCell<GraphCache>,
    f: impl FnOnce(&mut GraphCache) -> R,
) -> R {
    f(&mut cell.borrow_mut())
}

/// One cached value with its key; mismatch returns `None`.
pub(crate) struct CacheSlot<K, V> {
    entry: Option<(K, V)>,
}

impl<K, V> Default for CacheSlot<K, V> {
    fn default() -> Self {
        Self { entry: None }
    }
}

impl<K: PartialEq, V: Clone> CacheSlot<K, V> {
    pub(crate) fn get(&self, key: &K) -> Option<V> {
        self.entry
            .as_ref()
            .filter(|(stored, _)| stored == key)
            .map(|(_, value)| value.clone())
    }

    pub(crate) fn set(&mut self, key: K, value: V) {
        self.entry = Some((key, value));
    }
}

/// The graph-affecting slice of the settings document.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SettingsKey {
    pub(crate) hide_evaluation: bool,
    pub(crate) group_by_type: bool,
    pub(crate) group_layout: GroupLayout,
}

impl SettingsKey {
    pub(crate) fn new(settings: &crate::settings::Settings) -> Self {
        Self {
            hide_evaluation: settings.hide_evaluation,
            group_by_type: settings.group_by_type,
            group_layout: settings.group_layout,
        }
    }
}

/// Key for visibility/order derivations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct VisibleKey {
    pub(crate) model_rev: u64,
    pub(crate) settings: SettingsKey,
    pub(crate) expansion_rev: u64,
    pub(crate) history_auto_rev: u64,
    pub(crate) diff_active: bool,
}

/// Key for the filtered/search-narrowed visible list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct VisibleIdsKey {
    pub(crate) visible: VisibleKey,
    pub(crate) selection: Selection,
    pub(crate) filters: Filters,
    pub(crate) search: String,
}

/// Key for the selected neighbourhood.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct NeighbourhoodKey {
    pub(crate) model_rev: u64,
    pub(crate) settings: SettingsKey,
    pub(crate) selection: Selection,
}

/// Lowercased searchable components of one node.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SearchHaystack {
    parts: Vec<String>,
}

impl SearchHaystack {
    pub(crate) fn matches(&self, query_lower: &str) -> bool {
        self.parts.iter().any(|part| part.contains(query_lower))
    }
}

/// All pure derived graph reads cached together.
#[derive(Default)]
pub(crate) struct GraphCache {
    pub(crate) expansion: CacheSlot<(u64, u64), Rc<ExpansionState>>,
    pub(crate) visible_nodes: CacheSlot<VisibleKey, Rc<BTreeSet<String>>>,
    pub(crate) store_order: CacheSlot<(u64, SettingsKey), Rc<Vec<String>>>,
    pub(crate) selectable_order: CacheSlot<VisibleKey, Rc<Vec<String>>>,
    pub(crate) search_index: CacheSlot<u64, Rc<BTreeMap<String, SearchHaystack>>>,
    pub(crate) visible_ids: CacheSlot<VisibleIdsKey, Rc<Vec<String>>>,
    pub(crate) adjacency: CacheSlot<u64, Rc<BTreeMap<String, BTreeSet<String>>>>,
    pub(crate) neighbourhood:
        CacheSlot<NeighbourhoodKey, Option<Rc<BTreeSet<String>>>>,
}

impl GraphCache {
    pub(crate) fn search_index_for(model: &Model) -> BTreeMap<String, SearchHaystack> {
        model
            .nodes
            .iter()
            .map(|(id, node)| {
                let mut parts = vec![
                    node.id.to_lowercase(),
                    node.short.to_lowercase(),
                    node.title.to_lowercase(),
                    node.kind_type.to_lowercase(),
                ];
                parts.extend(node.claims.iter().map(|claim| claim.path.to_lowercase()));
                (id.clone(), SearchHaystack { parts })
            })
            .collect()
    }

    pub(crate) fn adjacency_for(model: &Model) -> BTreeMap<String, BTreeSet<String>> {
        let mut adjacency: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for edge in &model.edges {
            adjacency
                .entry(edge.from.clone())
                .or_default()
                .insert(edge.to.clone());
            adjacency
                .entry(edge.to.clone())
                .or_default()
                .insert(edge.from.clone());
        }
        adjacency
    }

    pub(crate) fn neighbourhood_for(
        model: &Model,
        selection: &Selection,
        hide: bool,
        adjacency: &BTreeMap<String, BTreeSet<String>>,
    ) -> Option<BTreeSet<String>> {
        if selection.is_empty() {
            return None;
        }
        let is_connector = |id: &str| {
            model
                .nodes
                .get(id)
                .is_some_and(|node| node.kind == deccy::record::Kind::Connector)
        };
        let mut union = BTreeSet::new();
        for id in selection.ids_in_order(&model.order) {
            union.insert(id.clone());
            let Some(direct) = adjacency.get(&id) else {
                continue;
            };
            for neighbour in direct {
                union.insert(neighbour.clone());
                if hide && is_connector(neighbour) {
                    if let Some(second) = adjacency.get(neighbour) {
                        union.extend(second.iter().cloned());
                    }
                }
            }
        }
        Some(union)
    }
}
