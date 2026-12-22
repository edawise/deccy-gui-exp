//! Session-only expansion state for the view-only decision graph.
//!
//! A decision link is a directed premise -> conclusion path through zero or
//! more connectors. Decision neighbours are the endpoints of those links in
//! either direction; co-premises of one connector are never neighbours.
//! Ghosts reached by a connector-only path from a decision (either
//! direction) are leaves. This module is pure: no gpui types, no store I/O.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use deccy::record::Kind;

use crate::model::Model;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExpansionState {
    expanded: BTreeSet<String>,
}

impl ExpansionState {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_expanded(&self, id: &str) -> bool {
        self.expanded.contains(id)
    }

    pub fn expanded(&self) -> &BTreeSet<String> {
        &self.expanded
    }

    pub fn expand(&mut self, model: &Model, id: &str) -> bool {
        if !is_expandable(model, id) && !is_isolated_decision(model, id) {
            return false;
        }
        self.expanded.insert(id.to_string());
        true
    }

    pub fn collapse(&mut self, id: &str) -> bool {
        self.expanded.remove(id)
    }

    pub fn toggle(&mut self, model: &Model, id: &str) -> bool {
        if !is_expandable(model, id) && !is_isolated_decision(model, id) {
            return false;
        }
        if self.expanded.contains(id) {
            self.expanded.remove(id);
        } else {
            self.expanded.insert(id.to_string());
        }
        true
    }

    pub fn expand_all(&mut self, model: &Model) {
        for id in decisions(model) {
            if is_expandable(model, &id) {
                self.expanded.insert(id);
            }
        }
    }

    pub fn collapse_all(&mut self) {
        self.expanded.clear();
    }

    pub fn prune(&mut self, model: &Model) {
        self.expanded.retain(|id| is_decision(model, id));
    }

    /// A copy of this state with `extra` ids also expanded. The receiver is
    /// untouched, so a temporary reveal never becomes the user's expansion.
    pub fn union(&self, extra: &BTreeSet<String>) -> ExpansionState {
        let mut expanded = self.expanded.clone();
        expanded.extend(extra.iter().cloned());
        ExpansionState { expanded }
    }
}

/// A decision alone in its graph has no neighbours to reveal, but expansion is
/// still keyed by node id (the history stack shares one id across versions), so
/// it stays a harmless, remembered no-op.
fn is_isolated_decision(model: &Model, id: &str) -> bool {
    is_decision(model, id) && model.nodes.len() == 1 && model.ghosts.is_empty()
}

fn is_decision(model: &Model, id: &str) -> bool {
    model
        .nodes
        .get(id)
        .is_some_and(|node| node.kind == Kind::Decision)
}

fn is_connector(model: &Model, id: &str) -> bool {
    model
        .nodes
        .get(id)
        .is_some_and(|node| node.kind == Kind::Connector)
}

fn is_ghost(model: &Model, id: &str) -> bool {
    model.ghosts.contains_key(id)
}

fn decisions(model: &Model) -> Vec<String> {
    model
        .nodes
        .iter()
        .filter(|(_, node)| node.kind == Kind::Decision)
        .map(|(id, _)| id.clone())
        .collect()
}

fn adjacency(model: &Model, forward: bool) -> BTreeMap<String, BTreeSet<String>> {
    let mut adj: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for edge in &model.edges {
        let (from, to) = if forward {
            (&edge.from, &edge.to)
        } else {
            (&edge.to, &edge.from)
        };
        adj.entry(from.clone()).or_default().insert(to.clone());
        adj.entry(to.clone()).or_default();
    }
    adj
}

/// Endpoints reached from `start` by walking `adj`, continuing only through
/// connectors. Each result carries the connector path taken to reach it.
fn directed_paths(
    model: &Model,
    adj: &BTreeMap<String, BTreeSet<String>>,
    start: &str,
) -> Vec<(String, Vec<String>)> {
    fn visit(
        model: &Model,
        adj: &BTreeMap<String, BTreeSet<String>>,
        current: &str,
        visited: &BTreeSet<String>,
        path: &mut Vec<String>,
        out: &mut Vec<(String, Vec<String>)>,
    ) {
        let Some(neighbours) = adj.get(current) else {
            return;
        };
        for next in neighbours {
            if is_connector(model, next) {
                if visited.contains(next) {
                    continue;
                }
                let mut next_visited = visited.clone();
                next_visited.insert(next.clone());
                path.push(next.clone());
                visit(model, adj, next, &next_visited, path, out);
                path.pop();
            } else {
                out.push((next.clone(), path.clone()));
            }
        }
    }
    let mut out = Vec::new();
    visit(model, adj, start, &BTreeSet::new(), &mut Vec::new(), &mut out);
    // Dedup identical (endpoint, connector set) results deterministically.
    let mut seen: BTreeSet<(String, BTreeSet<String>)> = BTreeSet::new();
    out.retain(|(end, path)| seen.insert((end.clone(), path.iter().cloned().collect())));
    out
}

fn links_with_paths(
    model: &Model,
) -> BTreeMap<(String, String), Vec<BTreeSet<String>>> {
    let adj = adjacency(model, true);
    let mut links: BTreeMap<(String, String), Vec<BTreeSet<String>>> = BTreeMap::new();
    for start in decisions(model) {
        for (end, path) in directed_paths(model, &adj, &start) {
            if end == start || !is_decision(model, &end) {
                continue;
            }
            let entry = links.entry((start.clone(), end)).or_default();
            let set: BTreeSet<String> = path.into_iter().collect();
            if !entry.contains(&set) {
                entry.push(set);
            }
        }
    }
    links
}

fn ghost_links_with_paths(
    model: &Model,
) -> BTreeMap<(String, String), Vec<BTreeSet<String>>> {
    let forward = adjacency(model, true);
    let backward = adjacency(model, false);
    let mut links: BTreeMap<(String, String), Vec<BTreeSet<String>>> = BTreeMap::new();
    for start in decisions(model) {
        for adj in [&forward, &backward] {
            for (end, path) in directed_paths(model, adj, &start) {
                if !is_ghost(model, &end) {
                    continue;
                }
                let entry = links.entry((start.clone(), end)).or_default();
                let set: BTreeSet<String> = path.into_iter().collect();
                if !entry.contains(&set) {
                    entry.push(set);
                }
            }
        }
    }
    links
}

pub fn decision_links(model: &Model) -> BTreeSet<(String, String)> {
    links_with_paths(model).into_keys().collect()
}

fn neighbour_map(model: &Model) -> BTreeMap<String, BTreeSet<String>> {
    let mut map: BTreeMap<String, BTreeSet<String>> = decisions(model)
        .into_iter()
        .map(|id| (id, BTreeSet::new()))
        .collect();
    for (from, to) in decision_links(model) {
        map.entry(from.clone()).or_default().insert(to.clone());
        map.entry(to).or_default().insert(from);
    }
    map
}

pub fn decision_neighbours(model: &Model, id: &str) -> BTreeSet<String> {
    neighbour_map(model)
        .get(id)
        .cloned()
        .unwrap_or_default()
}

pub fn ghost_neighbours(model: &Model, id: &str) -> BTreeSet<String> {
    if !is_decision(model, id) {
        return BTreeSet::new();
    }
    ghost_links_with_paths(model)
        .into_keys()
        .filter(|(decision, _)| decision == id)
        .map(|(_, ghost)| ghost)
        .collect()
}

pub fn is_expandable(model: &Model, id: &str) -> bool {
    is_decision(model, id)
        && (!decision_neighbours(model, id).is_empty()
            || !ghost_neighbours(model, id).is_empty())
}

pub fn root_decisions(model: &Model) -> BTreeSet<String> {
    let all: BTreeSet<String> = decisions(model).into_iter().collect();
    let links = decision_links(model);
    let has_incoming: BTreeSet<String> = links.iter().map(|(_, to)| to.clone()).collect();
    let mut roots: BTreeSet<String> = all
        .iter()
        .filter(|id| !has_incoming.contains(*id))
        .cloned()
        .collect();

    // Undirected components over decision links; a component with no
    // in-degree-0 member (a pure cycle) seeds its lowest id.
    let neighbours = neighbour_map(model);
    let mut visited: BTreeSet<String> = BTreeSet::new();
    for start in &all {
        if !visited.insert(start.clone()) {
            continue;
        }
        let mut component: BTreeSet<String> = BTreeSet::new();
        let mut queue = VecDeque::from([start.clone()]);
        component.insert(start.clone());
        while let Some(current) = queue.pop_front() {
            if let Some(nexts) = neighbours.get(&current) {
                for next in nexts {
                    if component.insert(next.clone()) {
                        visited.insert(next.clone());
                        queue.push_back(next.clone());
                    }
                }
            }
        }
        if !component.iter().any(|id| roots.contains(id)) {
            if let Some(lowest) = component.iter().next() {
                roots.insert(lowest.clone());
            }
        }
    }
    roots
}

pub fn visible_decisions(model: &Model, state: &ExpansionState) -> BTreeSet<String> {
    let neighbours = neighbour_map(model);
    let mut visible = root_decisions(model);
    loop {
        let mut added = false;
        for id in visible.clone() {
            if state.is_expanded(&id) {
                if let Some(nexts) = neighbours.get(&id) {
                    for next in nexts {
                        if visible.insert(next.clone()) {
                            added = true;
                        }
                    }
                }
            }
        }
        if !added {
            break;
        }
    }
    visible
}

pub fn visible_nodes(
    model: &Model,
    state: &ExpansionState,
    hide_connectors: bool,
) -> BTreeSet<String> {
    let visible = visible_decisions(model, state);
    let mut result = visible.clone();
    if !hide_connectors {
        for ((from, to), paths) in links_with_paths(model) {
            if visible.contains(&from) && visible.contains(&to) {
                for path in paths {
                    result.extend(path);
                }
            }
        }
    }
    for ((decision, ghost), paths) in ghost_links_with_paths(model) {
        if visible.contains(&decision) && state.is_expanded(&decision) {
            result.insert(ghost);
            if !hide_connectors {
                for path in paths {
                    result.extend(path);
                }
            }
        }
    }
    result
}

pub fn effective_visible_nodes(
    model: &Model,
    state: &ExpansionState,
    hide_connectors: bool,
    _diff_active: bool,
) -> BTreeSet<String> {
    // Diff mode is an overlay on the same graph, not a full expansion:
    // it respects the current expansion state exactly like the normal view.
    visible_nodes(model, state, hide_connectors)
}

/// Sorted-BFS path from any root to `target` in the undirected decision
/// graph, inclusive of both ends.
fn bfs_decision_path(model: &Model, target: &str) -> Option<Vec<String>> {
    let neighbours = neighbour_map(model);
    let roots = root_decisions(model);
    let mut parent: BTreeMap<String, Option<String>> = BTreeMap::new();
    let mut queue: VecDeque<String> = VecDeque::new();
    for root in &roots {
        if parent.insert(root.clone(), None).is_none() {
            queue.push_back(root.clone());
        }
    }
    while let Some(current) = queue.pop_front() {
        if current == target {
            break;
        }
        if let Some(nexts) = neighbours.get(&current) {
            for next in nexts {
                if !parent.contains_key(next) {
                    parent.insert(next.clone(), Some(current.clone()));
                    queue.push_back(next.clone());
                }
            }
        }
    }
    if !parent.contains_key(target) {
        return None;
    }
    let mut path = Vec::new();
    let mut cursor = Some(target.to_string());
    while let Some(id) = cursor {
        path.push(id.clone());
        cursor = parent.get(&id).cloned().flatten();
    }
    path.reverse();
    Some(path)
}

fn path_expansions(path: &[String]) -> BTreeSet<String> {
    if path.len() <= 1 {
        BTreeSet::new()
    } else {
        path[..path.len() - 1].iter().cloned().collect()
    }
}

pub fn reveal_for_search(
    model: &Model,
    state: &ExpansionState,
    targets: &BTreeSet<String>,
) -> ExpansionState {
    let mut result = state.clone();
    let ghost_links = ghost_links_with_paths(model);
    let links = links_with_paths(model);
    for target in targets {
        // Already visible under the accumulating reveal: nothing new.
        if is_decision(model, target) {
            if visible_decisions(model, &result).contains(target) {
                continue;
            }
            if let Some(path) = bfs_decision_path(model, target) {
                result.expanded.extend(path_expansions(&path));
            }
        } else if is_ghost(model, target) {
            if visible_nodes(model, &result, false).contains(target) {
                continue;
            }
            let mut best: Option<(usize, String, BTreeSet<String>)> = None;
            for (decision, ghost) in ghost_links.keys() {
                if ghost != target {
                    continue;
                }
                if let Some(path) = bfs_decision_path(model, decision) {
                    let mut set = path_expansions(&path);
                    set.insert(decision.clone());
                    let candidate = (path.len(), decision.clone(), set);
                    if best.as_ref().is_none_or(|current| {
                        (candidate.0, &candidate.1) < (current.0, &current.1)
                    }) {
                        best = Some(candidate);
                    }
                }
            }
            if let Some((_, _, set)) = best {
                result.expanded.extend(set);
            }
        } else if is_connector(model, target) {
            if visible_nodes(model, &result, false).contains(target) {
                continue;
            }
            let mut best: Option<(usize, String, BTreeSet<String>)> = None;
            let mut consider = |score: usize, key: String, set: BTreeSet<String>| {
                let candidate = (score, key, set);
                if best.as_ref().is_none_or(|current| {
                    (candidate.0, &candidate.1) < (current.0, &current.1)
                }) {
                    best = Some(candidate);
                }
            };
            for ((from, to), paths) in &links {
                if !paths.iter().any(|path| path.contains(target)) {
                    continue;
                }
                if let (Some(p_from), Some(p_to)) = (
                    bfs_decision_path(model, from),
                    bfs_decision_path(model, to),
                ) {
                    let mut set = path_expansions(&p_from);
                    set.extend(path_expansions(&p_to));
                    consider(
                        p_from.len() + p_to.len(),
                        format!("link:{from}->{to}"),
                        set,
                    );
                }
            }
            for ((decision, ghost), paths) in &ghost_links {
                if !paths.iter().any(|path| path.contains(target)) {
                    continue;
                }
                if let Some(path) = bfs_decision_path(model, decision) {
                    let mut set = path_expansions(&path);
                    set.insert(decision.clone());
                    consider(path.len(), format!("ghost:{decision}->{ghost}"), set);
                }
            }
            if let Some((_, _, set)) = best {
                result.expanded.extend(set);
            }
        }
        // Unknown targets change nothing.
    }
    result
}
