//! Adversarial judge tests for Stage 1A cache invalidation, layout equivalence
//! and incremental drag geometry. Test-only: no production module imports this.

use std::collections::{BTreeMap, BTreeSet};

use crate::app_state::AppState;
use crate::background::ReloadResult;
use crate::history::{ChangeKind, ChangeLayer, EdgeKey, RevisionId};
use crate::history_view::{HistoryListing, HistoryRow, HistoryView, RangeCoverage};
use crate::layout::{self, EdgeFlags};
use crate::model::{
    Badness, ClaimRow, Counts, End, Finding, Ghost, Level, Model, VisEdge, VisNode,
};
use crate::selection::Selection;

// ---------------------------------------------------------------------------
// Model builders
// ---------------------------------------------------------------------------

fn decision_card(id: &str, kind_type: &str) -> VisNode {
    VisNode {
        id: id.to_string(),
        short: id.chars().take(8).collect(),
        kind: deccy::record::Kind::Decision,
        kind_type: kind_type.to_string(),
        title: format!("Decision {id}"),
        digest: "0".repeat(64),
        rationale: None,
        claims: Vec::new(),
        head: Vec::new(),
        tail: Vec::new(),
        bad: Badness::default(),
        findings: Vec::new(),
    }
}

fn decision_with(id: &str, kind_type: &str, title: &str, claim_path: Option<&str>) -> VisNode {
    let mut node = decision_card(id, kind_type);
    node.title = title.to_string();
    if let Some(path) = claim_path {
        node.claims.push(ClaimRow {
            path: path.to_string(),
            at: "0".repeat(64),
            drift: None,
            missing: None,
        });
    }
    node
}

fn connector_card(id: &str, kind_type: &str) -> VisNode {
    VisNode {
        id: id.to_string(),
        short: id.chars().take(8).collect(),
        kind: deccy::record::Kind::Connector,
        kind_type: kind_type.to_string(),
        title: format!("Connector {id}"),
        digest: "0".repeat(64),
        rationale: None,
        claims: Vec::new(),
        head: Vec::new(),
        tail: Vec::new(),
        bad: Badness::default(),
        findings: Vec::new(),
    }
}

fn edge(from: &str, to: &str) -> VisEdge {
    VisEdge {
        from: from.to_string(),
        to: to.to_string(),
        ends: vec![End::Head],
        stale: false,
        unpinned: false,
        cycle: false,
        dangling: false,
    }
}

fn flags_of(edge: &VisEdge) -> EdgeFlags {
    EdgeFlags {
        stale: edge.stale,
        unpinned: edge.unpinned,
        dangling: edge.dangling,
        cycle: edge.cycle,
    }
}

fn model(nodes: Vec<VisNode>, edges: Vec<VisEdge>) -> Model {
    let order = nodes.iter().map(|node| node.id.clone()).collect();
    Model {
        root: std::path::PathBuf::from("/unused"),
        vcs: deccy::vcs::Backend::None,
        nodes: nodes
            .into_iter()
            .map(|node| (node.id.clone(), node))
            .collect(),
        order,
        edges,
        ghosts: BTreeMap::new(),
        findings: Vec::new(),
        counts: Counts::default(),
        conflicts: crate::conflicts::ConflictState::NoVcs,
    }
}

fn simple_chain_model() -> Model {
    model(
        vec![
            decision_card("A", "storage"),
            decision_card("B", "model"),
            decision_card("C", "schema"),
        ],
        vec![edge("A", "B"), edge("B", "C")],
    )
}

// ---------------------------------------------------------------------------
// 1. History derived-cache invalidation
// ---------------------------------------------------------------------------

fn history_chain_view() -> HistoryView {
    let mut rows = vec![
        HistoryRow::new("c1", &[], "main", "one"),
        HistoryRow::new("c2", &["c1"], "main", "two"),
        HistoryRow::new("c3", &["c2"], "main", "three"),
    ];
    rows.reverse();
    let mut view = HistoryView::new();
    view.set_listing(HistoryListing::Ready(rows));
    assert!(view.select_branch("main", "c3"));
    assert!(view.focus_revision("main", "c3"));
    assert!(view.set_anchor("main", RevisionId::commit("c1")));
    view
}

fn layer_for(from: &str, to: &str, node: &str) -> ChangeLayer {
    let mut layer = ChangeLayer::new(
        EdgeKey::new(RevisionId::commit(from), RevisionId::commit(to)),
        RevisionId::commit(to),
    );
    layer.record(
        node,
        ChangeKind::Changed,
        &format!("digest-{node}"),
        &format!("src/{node}.rs"),
    );
    layer
}

#[test]
fn history_previous_change_invalidates_derived_cache() {
    let mut view = history_chain_view();
    let dag = view.dag();
    let request = view.request_for_range(&dag).expect("range request");
    assert_ne!(
        view.apply_answer(request, layer_for("c1", "c2", "node-a")),
        crate::history::CacheStatus::Stale
    );
    assert_ne!(
        view.apply_answer(request, layer_for("c2", "c3", "node-b")),
        crate::history::CacheStatus::Stale
    );

    // Populate every derived read while the range is anchor c1 -> focus c3.
    assert_eq!(view.range_edges(&dag).len(), 2);
    let before_marks = view.range_marks(&dag);
    assert_eq!(before_marks.len(), 2);
    assert_eq!(view.range_paths(&dag).len(), 2);
    let before_breadcrumb = view.breadcrumb(&dag);
    assert!(before_breadcrumb.contains("c3"), "{before_breadcrumb:?}");
    assert_eq!(view.range_state(&dag).len(), 2);
    assert_eq!(view.range_progress(&dag).answered, 2);

    let revisions = vec!["c1".to_string(), "c2".to_string(), "c3".to_string()];
    let stepped = view.previous_change(&revisions);
    assert_eq!(stepped, Some(RevisionId::commit("c2")));

    // New range is anchor c1 -> focus c2: only the c1->c2 edge and node-a.
    assert_eq!(
        (*view.range_edges(&dag)).clone(),
        vec![EdgeKey::new(
            RevisionId::commit("c1"),
            RevisionId::commit("c2")
        )],
        "previous_change must invalidate cached range_edges"
    );
    let marks = view.range_marks(&dag);
    assert!(marks.contains_key("node-a"), "{marks:?}");
    assert!(
        !marks.contains_key("node-b"),
        "previous_change left stale range_marks: {marks:?}"
    );
    let paths = view.range_paths(&dag);
    assert_eq!(
        paths.len(),
        1,
        "range_paths stayed stale after previous_change: {paths:?}"
    );
    assert_eq!(paths[0].node, "node-a");
    assert_eq!(
        view.range_progress(&dag).total,
        1,
        "range_progress.total stayed at the old range width"
    );
    assert_eq!(view.range_state(&dag).len(), 1);
    let breadcrumb = view.breadcrumb(&dag);
    assert!(
        breadcrumb.contains("c2"),
        "breadcrumb stayed stale: {breadcrumb:?}"
    );
}

#[test]
fn history_next_change_invalidates_derived_cache() {
    let mut view = history_chain_view();
    let dag = view.dag();
    // Cache one layer (c1->c2) while focus is c2.
    assert!(view.focus_revision("main", "c2"));
    let request = view.request_for_range(&dag).expect("range request");
    assert_ne!(
        view.apply_answer(request, layer_for("c1", "c2", "node-a")),
        crate::history::CacheStatus::Stale
    );
    assert_eq!(view.range_marks(&dag).len(), 1);

    // Move to c1 (anchor c1 == focus c1): the range is empty.
    assert!(view.focus_revision("main", "c1"));
    assert!(view.range_edges(&dag).is_empty());
    assert!(view.range_marks(&dag).is_empty());
    assert!(view.range_paths(&dag).is_empty());
    let before_breadcrumb = view.breadcrumb(&dag);
    assert!(before_breadcrumb.contains("c1"), "{before_breadcrumb:?}");

    // Stepping forward to c2 must reveal the cached c1->c2 layer.
    let revisions = vec!["c1".to_string(), "c2".to_string(), "c3".to_string()];
    let stepped = view.next_change(&revisions);
    assert_eq!(stepped, Some(RevisionId::commit("c2")));
    assert_eq!(
        (*view.range_edges(&dag)).clone(),
        vec![EdgeKey::new(
            RevisionId::commit("c1"),
            RevisionId::commit("c2")
        )],
        "next_change must invalidate cached range_edges"
    );
    let marks = view.range_marks(&dag);
    assert!(
        marks.contains_key("node-a"),
        "next_change left stale range_marks: {marks:?}"
    );
    assert_eq!(
        view.range_paths(&dag).len(),
        1,
        "range_paths stayed stale after next_change"
    );
    assert!(
        view.breadcrumb(&dag).contains("c2"),
        "breadcrumb stayed stale after next_change: {:?}",
        view.breadcrumb(&dag)
    );
}

#[test]
fn history_other_mutations_invalidate_derived_caches() {
    let mut rows = vec![
        HistoryRow::new("r0", &[], "main", "root"),
        HistoryRow::new("c1", &["r0"], "main", "one"),
        HistoryRow::new("c2", &["c1"], "main", "two"),
        HistoryRow::new("c3", &["c2"], "main", "three"),
        HistoryRow::new("f1", &["r0"], "feature", "feature"),
    ];
    rows.reverse();
    let mut view = HistoryView::new();
    view.set_listing(HistoryListing::Ready(rows));
    assert!(view.select_branch("main", "c3"));
    assert!(view.focus_revision("main", "c3"));
    assert!(view.set_anchor("main", RevisionId::commit("r0")));
    let dag = view.dag();
    let request = view.request_for_range(&dag).expect("range request");
    assert_ne!(
        view.apply_answer(request, layer_for("r0", "c1", "n0")),
        crate::history::CacheStatus::Stale
    );
    assert_ne!(
        view.apply_answer(request, layer_for("c1", "c2", "n1")),
        crate::history::CacheStatus::Stale
    );

    // Incremental answer: progress/marks update as the last layer lands.
    assert_eq!(view.range_progress(&dag).answered, 2);
    assert_eq!(view.range_marks(&dag).len(), 2);
    assert_ne!(
        view.apply_answer(request, layer_for("c2", "c3", "n2")),
        crate::history::CacheStatus::Stale
    );
    assert_eq!(view.range_progress(&dag).answered, 3);
    assert_eq!(view.range_marks(&dag).len(), 3);
    assert!(view.range_marks(&dag).contains_key("n2"));

    // Branch selection / primary change.
    assert!(view.select_branch("feature", "f1"));
    assert_eq!(
        view.branches()
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        vec!["main", "feature"]
    );
    assert!(view.set_primary("feature"));
    assert_eq!(
        view.branches()
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        vec!["feature", "main"],
        "set_primary must invalidate cached branches"
    );
    assert_eq!(
        view.filtered_branches()
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        vec!["feature", "main"]
    );
    assert!(view.set_primary("main"));

    // Branch filter.
    view.set_branch_filter("FEAT");
    assert_eq!(
        view.filtered_branches()
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        vec!["main", "feature"]
    );
    view.set_branch_filter("zzz");
    assert_eq!(
        view.filtered_branches()
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        vec!["main"],
        "the primary branch stays pinned while the filter narrows the rest"
    );
    view.set_branch_filter("");
    assert_eq!(view.filtered_branches().len(), 2);

    // Focus + anchor + clear anchor + restore anchor.
    assert!(view.focus_revision("main", "c2"));
    assert_eq!(view.range_edges(&dag).len(), 2);
    assert!(view.range_marks(&dag).contains_key("n1"));
    assert!(!view.range_marks(&dag).contains_key("n2"));
    assert!(view.clear_anchor("main"));
    assert_eq!(
        (*view.range_edges(&dag)).clone(),
        vec![EdgeKey::new(
            RevisionId::commit("c1"),
            RevisionId::commit("c2")
        )],
        "clear_anchor must invalidate cached range_edges to the parent lens edge"
    );
    assert!(view.set_anchor("main", RevisionId::commit("r0")));
    assert_eq!(view.range_edges(&dag).len(), 2);
    assert!(view.clear_anchor("main"));
    assert!(view.focus_working_tree("main"));
    let working_edge = EdgeKey::new(RevisionId::commit("c3"), RevisionId::WorkingTree);
    assert_eq!((*view.range_edges(&dag)).clone(), vec![working_edge]);
    assert!(view.range_marks(&dag).is_empty());

    // Working-tree layer + working bump.
    let key = view.working_key();
    let mut working_layer = ChangeLayer::new(
        EdgeKey::new(RevisionId::commit("c3"), RevisionId::WorkingTree),
        RevisionId::WorkingTree,
    );
    working_layer.record("nw", ChangeKind::Added, "digest-nw", "src/w.rs");
    assert!(view.set_working_layer(key, working_layer.clone()));
    assert!(view.range_marks(&dag).contains_key("nw"));
    assert_eq!(view.range_paths(&dag).len(), 1);
    assert_eq!(view.range_progress(&dag).answered, 1);
    assert_eq!(view.lens_marks(&dag).len(), 1);
    view.bump_working();
    assert!(view.range_marks(&dag).is_empty());
    assert!(view.range_paths(&dag).is_empty());
    assert_eq!(view.range_progress(&dag).answered, 0);
    assert!(view.lens_marks(&dag).is_empty());
}

#[test]
fn history_failure_and_coverage_invalidate_derived_cache() {
    let mut rows = vec![
        HistoryRow::new("r0", &[], "main", "root"),
        HistoryRow::new("c1", &["r0"], "main", "one"),
    ];
    rows.reverse();
    let mut view = HistoryView::new();
    view.set_listing(HistoryListing::Ready(rows));
    assert!(view.select_branch("main", "c1"));
    assert!(view.focus_revision("main", "c1"));
    assert!(view.set_anchor("main", RevisionId::commit("r0")));
    let dag = view.dag();
    let request = view.request_for_range(&dag).expect("range request");
    let edge = EdgeKey::new(RevisionId::commit("r0"), RevisionId::commit("c1"));
    assert_ne!(
        view.apply_answer(request, layer_for("r0", "c1", "n0")),
        crate::history::CacheStatus::Stale
    );
    assert_eq!(view.range_coverage(&dag), RangeCoverage::Final);
    assert_eq!(view.range_progress(&dag).answered, 1);

    assert!(view.record_layer_failure(request, edge.clone(), "diff refused"));
    assert_eq!(
        view.range_coverage(&dag),
        RangeCoverage::Provisional,
        "record_layer_failure must invalidate cached range_coverage"
    );
    assert!(view.range_errors().contains_key(&edge));

    assert!(view.focus_revision("main", "c1"));
    assert_eq!(
        view.range_coverage(&dag),
        RangeCoverage::Final,
        "leaving the failing range must clear provisional coverage"
    );
    assert!(view.range_errors().is_empty());
}

// ---------------------------------------------------------------------------
// 2. GraphCache visibility/search/order/neighbourhood + invalidation
// ---------------------------------------------------------------------------

fn cache_model() -> Model {
    let a = decision_with(
        "node-aaaa",
        "storage",
        "Alpha Storage",
        Some("src/alpha.rs"),
    );
    let mut b = decision_with("node-bbbb", "model", "Beta Model", Some("docs/beta.md"));
    b.bad.drift = 1;
    let mut c = decision_with("node-cccc", "schema", "Gamma", Some("src/secret.rs"));
    c.findings = vec![0];
    let mut e = connector_card("node-eeee", "check");
    e.bad.stale = 1;
    let mut built = model(
        vec![a, b, c, e],
        vec![
            edge("node-aaaa", "node-eeee"),
            edge("node-eeee", "node-bbbb"),
            edge("node-bbbb", "node-cccc"),
        ],
    );
    built.findings = vec![Finding {
        code: "problem".to_string(),
        line: "a validate problem".to_string(),
        level: Level::Problem,
        node: Some("node-cccc".to_string()),
    }];
    built
}

fn reference_node_matches(model: &Model, id: &str, query_lower: &str) -> bool {
    let Some(node) = model.nodes.get(id) else {
        return false;
    };
    node.id.to_lowercase().contains(query_lower)
        || node.short.to_lowercase().contains(query_lower)
        || node.title.to_lowercase().contains(query_lower)
        || node.kind_type.to_lowercase().contains(query_lower)
        || node
            .claims
            .iter()
            .any(|claim| claim.path.to_lowercase().contains(query_lower))
}

fn reference_store_order(model: &Model, hide: bool) -> Vec<String> {
    model
        .order
        .iter()
        .filter(|id| model.nodes.contains_key(*id))
        .filter(|id| !hide || model.nodes[*id].kind != deccy::record::Kind::Connector)
        .cloned()
        .collect()
}

fn reference_visible_ids(state: &AppState, expected_visible: &BTreeSet<String>) -> Vec<String> {
    let model = state.active_model().expect("active model");
    let query = state.panels.search.trim().to_lowercase();
    reference_store_order(model, state.settings.hide_evaluation)
        .into_iter()
        .filter(|id| expected_visible.contains(id))
        .filter(|id| state.panels.filters.matches(model, id))
        .filter(|id| query.is_empty() || reference_node_matches(model, id, &query))
        .collect()
}

fn reference_neighbourhood(
    model: &Model,
    selection: &Selection,
    hide: bool,
) -> Option<BTreeSet<String>> {
    if selection.is_empty() {
        return None;
    }
    let mut adjacency: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for edge in &model.edges {
        adjacency
            .entry(edge.from.as_str())
            .or_default()
            .insert(edge.to.as_str());
        adjacency
            .entry(edge.to.as_str())
            .or_default()
            .insert(edge.from.as_str());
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
        let Some(direct) = adjacency.get(id.as_str()) else {
            continue;
        };
        for neighbour in direct {
            union.insert((*neighbour).to_string());
            if hide && is_connector(neighbour) {
                if let Some(second) = adjacency.get(neighbour) {
                    union.extend(second.iter().map(|id| (*id).to_string()));
                }
            }
        }
    }
    Some(union)
}

fn reference_visible_set(state: &AppState) -> BTreeSet<String> {
    let model = state.active_model().expect("active model");
    let expansion = if state.history_auto_expansion().is_empty() {
        state.expansion.clone()
    } else {
        state.expansion.union(&state.history_auto_expansion())
    };
    crate::expansion::effective_visible_nodes(
        model,
        &expansion,
        state.settings.hide_evaluation,
        state.active_result().is_some(),
    )
}

#[test]
fn graph_cache_tracks_expansion_history_auto_settings_selection_search_and_filters() {
    let mut state = AppState::default();
    state.model = Some(cache_model());
    let model = state.model.as_ref().expect("model");
    state.expansion.expand_all(model);

    let assert_consistent = |state: &AppState, label: &str| {
        let expected_visible = reference_visible_set(state);
        assert_eq!(
            (*state.graph_visible_nodes()).clone(),
            expected_visible,
            "{label}: graph_visible_nodes diverged from the uncached projection"
        );
        assert_eq!(
            (*state.cached_store_order()).clone(),
            reference_store_order(
                state.active_model().expect("model"),
                state.settings.hide_evaluation
            ),
            "{label}: store_order diverged"
        );
        let expected_selectable: Vec<String> = reference_store_order(
            state.active_model().expect("model"),
            state.settings.hide_evaluation,
        )
        .into_iter()
        .filter(|id| expected_visible.contains(id))
        .collect();
        assert_eq!(
            (*state.cached_selectable_order()).clone(),
            expected_selectable,
            "{label}: selectable_order diverged"
        );
        assert_eq!(
            (*state.cached_visible_ids()).clone(),
            reference_visible_ids(state, &expected_visible),
            "{label}: visible_ids diverged"
        );
        let expected_neighbourhood = reference_neighbourhood(
            state.active_model().expect("model"),
            &state.selection,
            state.settings.hide_evaluation,
        );
        assert_eq!(
            state.cached_selected_neighbourhood().as_deref().cloned(),
            expected_neighbourhood,
            "{label}: selected neighbourhood diverged"
        );
    };

    // Warm all caches with the expanded, unhidden graph.
    assert_consistent(&state, "baseline");
    let order = state.cached_selectable_order();
    assert!(order.contains(&"node-eeee".to_string()));

    // Hiding evaluation removes the connector from store/search/selectable
    // orders and graph visibility once the settings key changes.
    state.settings.hide_evaluation = true;
    assert_consistent(&state, "hide connectors");
    assert!(!state
        .cached_store_order()
        .contains(&"node-eeee".to_string()));
    assert!(!state
        .cached_visible_ids()
        .contains(&"node-eeee".to_string()));
    state.settings.hide_evaluation = false;

    // Search matches id, short, title, kind_type and claim paths, case-folded.
    for query in [
        "",
        "ALPHA",
        "node-bbbb",
        "Gamma",
        "schema",
        "docs/beta.md",
        "check",
    ] {
        state.panels.search = query.to_string();
        assert_consistent(&state, &format!("search={query:?}"));
    }
    state.panels.search = "ALPHA".to_string();
    assert_eq!(
        (*state.cached_visible_ids()).clone(),
        vec!["node-aaaa".to_string()]
    );
    state.panels.search.clear();

    // Filters narrow visible ids by the same predicates as before.
    state.panels.filters = Default::default();
    state.panels.filters.stale = true;
    assert_consistent(&state, "filter stale");
    assert_eq!(
        (*state.cached_visible_ids()).clone(),
        vec!["node-eeee".to_string()]
    );
    state.panels.filters = Default::default();
    state.panels.filters.drift = true;
    assert_consistent(&state, "filter drift");
    assert_eq!(
        (*state.cached_visible_ids()).clone(),
        vec!["node-bbbb".to_string()]
    );
    state.panels.filters.problems = true;
    assert_consistent(&state, "filter drift+problems");
    assert_eq!(
        (*state.cached_visible_ids()).clone(),
        vec!["node-bbbb".to_string(), "node-cccc".to_string()]
    );
    state.panels.filters = Default::default();
    state.panels.filters.stale = true;
    state.panels.search = "Beta".to_string();
    assert_consistent(&state, "filter+search");
    assert!(state.cached_visible_ids().is_empty());
    state.panels.filters = Default::default();
    state.panels.search.clear();

    // Selection and primary/extra changes update the cached neighbourhood,
    // including the two-hop connector expansion when connectors are hidden.
    let order = state.cached_selectable_order();
    state.selection.select_only("node-aaaa", &order);
    assert_consistent(&state, "select A");
    assert_eq!(
        state
            .cached_selected_neighbourhood()
            .expect("selection has a neighbourhood")
            .iter()
            .cloned()
            .collect::<BTreeSet<_>>(),
        BTreeSet::from(["node-aaaa".to_string(), "node-eeee".to_string()])
    );
    state.selection.clear();
    state.selection.select_only("node-bbbb", &order);
    assert_consistent(&state, "select B");
    assert!(state
        .cached_selected_neighbourhood()
        .expect("selection")
        .contains("node-cccc"));
    state.settings.hide_evaluation = true;
    let hidden_order = state.cached_selectable_order();
    state.selection.select_only("node-aaaa", &hidden_order);
    assert_consistent(&state, "select A with connectors hidden");
    assert_eq!(
        state
            .cached_selected_neighbourhood()
            .expect("selection")
            .iter()
            .cloned()
            .collect::<BTreeSet<_>>(),
        BTreeSet::from([
            "node-aaaa".to_string(),
            "node-bbbb".to_string(),
            "node-eeee".to_string()
        ])
    );
    state.settings.hide_evaluation = false;
    state.selection.clear();

    // Expansion revision invalidates visibility; history_auto unions over the
    // base expansion and its revision invalidates again.
    state.expansion.collapse_all();
    assert_consistent(&state, "collapsed");
    assert!(!state.graph_visible_nodes().contains("node-bbbb"));
    state.set_history_auto(BTreeSet::from(["node-aaaa".to_string()]));
    assert_consistent(&state, "history auto reveals A's neighbour");
    assert!(state.graph_visible_nodes().contains("node-bbbb"));
    assert!(!state.graph_visible_nodes().contains("node-cccc"));
    state.set_history_auto(BTreeSet::new());
    assert_consistent(&state, "history auto cleared");
    assert!(!state.graph_visible_nodes().contains("node-bbbb"));
    state.clear_history_auto();
    assert_consistent(&state, "clear_history_auto no-op");
}

#[test]
fn app_state_caches_follow_apply_reload_model_change() {
    let mut state = AppState::default();
    state.model = Some(simple_chain_model());
    let order = state.cached_selectable_order();
    assert_eq!(
        (*state.cached_store_order()).clone(),
        vec!["A".to_string(), "B".to_string(), "C".to_string()]
    );
    state.selection.select_only("A", &order);
    assert!(state.cached_selected_neighbourhood().is_some());
    state.panels.search = "storage".to_string();
    assert_eq!((*state.cached_visible_ids()).clone(), vec!["A".to_string()]);
    assert!(state.search_matches("A", "storage"));
    assert!(!state.search_matches("B", "storage"));
    state.panels.search.clear();

    let next_model = model(
        vec![decision_card("X", "network"), decision_card("Y", "network")],
        vec![edge("X", "Y")],
    );
    state.apply_reload(ReloadResult {
        generation: state.generation,
        result: Ok(next_model),
    });

    assert_eq!(
        state.active_model().expect("model").order,
        vec!["X".to_string(), "Y".to_string()]
    );
    assert_eq!(
        (*state.cached_store_order()).clone(),
        vec!["X".to_string(), "Y".to_string()],
        "store_order stayed cached from the previous model"
    );
    assert_eq!(
        (*state.cached_selectable_order()).clone(),
        vec!["X".to_string()],
        "selectable_order stayed cached from the previous model/expansion"
    );
    assert!(state.cached_selected_neighbourhood().is_none());
    assert!(!state.search_matches("A", "storage"));
    state.panels.search = "network".to_string();
    assert_eq!((*state.cached_visible_ids()).clone(), vec!["X".to_string()]);
}

#[test]
fn app_state_new_does_not_run_history_listing_but_bootstrap_does() {
    let root =
        std::env::temp_dir().join(format!("deccy-gui-stage1a-no-sync-{}", std::process::id()));
    let mut state = AppState::new(root, None);
    assert!(
        matches!(state.history().listing(), HistoryListing::Idle),
        "AppState::new must leave history listing to background::setup/poll, got {:?}",
        state.history().listing()
    );
    state.bootstrap_history();
    assert!(
        matches!(
            state.history().listing(),
            HistoryListing::Ready(_) | HistoryListing::Failed(_)
        ),
        "the synchronous bootstrap helper must complete a waker-less listing"
    );
}

// ---------------------------------------------------------------------------
// 3. Condensed plans equivalence (reference is the pre-1A recursive walk)
// ---------------------------------------------------------------------------

fn reference_expand_forward(
    model: &Model,
    connector: &str,
    mut visited: BTreeSet<String>,
    acc: EdgeFlags,
) -> Vec<(String, EdgeFlags)> {
    let is_connector = |id: &str| {
        model
            .nodes
            .get(id)
            .is_some_and(|node| node.kind == deccy::record::Kind::Connector)
    };
    let mut ends = Vec::new();
    for edge in model.edges.iter().filter(|edge| edge.from == connector) {
        let flags = acc | flags_of(edge);
        if is_connector(&edge.to) {
            if visited.insert(edge.to.clone()) {
                ends.extend(reference_expand_forward(
                    model,
                    &edge.to,
                    visited.clone(),
                    flags,
                ));
            }
        } else {
            ends.push((edge.to.clone(), flags));
        }
    }
    ends
}

fn reference_expand_backward(
    model: &Model,
    connector: &str,
    mut visited: BTreeSet<String>,
    acc: EdgeFlags,
) -> Vec<(String, EdgeFlags)> {
    let is_connector = |id: &str| {
        model
            .nodes
            .get(id)
            .is_some_and(|node| node.kind == deccy::record::Kind::Connector)
    };
    let mut starts = Vec::new();
    for edge in model.edges.iter().filter(|edge| edge.to == connector) {
        let flags = acc | flags_of(edge);
        if is_connector(&edge.from) {
            if visited.insert(edge.from.clone()) {
                starts.extend(reference_expand_backward(
                    model,
                    &edge.from,
                    visited.clone(),
                    flags,
                ));
            }
        } else {
            starts.push((edge.from.clone(), flags));
        }
    }
    starts
}

fn reference_condensed(model: &Model) -> BTreeMap<(String, String), EdgeFlags> {
    let is_connector = |id: &str| {
        model
            .nodes
            .get(id)
            .is_some_and(|node| node.kind == deccy::record::Kind::Connector)
    };
    let mut merged: BTreeMap<(String, String), EdgeFlags> = BTreeMap::new();
    for edge in &model.edges {
        let starts = if is_connector(&edge.from) {
            reference_expand_backward(
                model,
                &edge.from,
                BTreeSet::from([edge.from.clone()]),
                EdgeFlags::default(),
            )
        } else {
            vec![(edge.from.clone(), EdgeFlags::default())]
        };
        let ends = if is_connector(&edge.to) {
            reference_expand_forward(
                model,
                &edge.to,
                BTreeSet::from([edge.to.clone()]),
                EdgeFlags::default(),
            )
        } else {
            vec![(edge.to.clone(), EdgeFlags::default())]
        };
        for (from, start_flags) in &starts {
            for (to, end_flags) in &ends {
                if from != to {
                    let combined = *start_flags | *end_flags | flags_of(edge);
                    *merged.entry((from.clone(), to.clone())).or_default() |= combined;
                }
            }
        }
    }
    merged
}

fn random_state(seed: &mut u64) -> u64 {
    *seed = seed
        .wrapping_mul(6364136223846793005)
        .wrapping_add(1442695040888963407);
    *seed >> 33
}

#[test]
fn condensed_plans_match_reference_on_random_cyclic_multigraphs() {
    let mut seed = 0x5eed_1a00_0717_u64;
    for case in 0..80 {
        let node_count = 4 + (random_state(&mut seed) % 5) as usize;
        let ghost_count = (random_state(&mut seed) % 2) as usize;
        let ids: Vec<String> = (0..node_count).map(|i| format!("n{i}")).collect();
        let ghost_ids: Vec<String> = (0..ghost_count).map(|i| format!("g{i}")).collect();
        let all_ids: Vec<String> = ids.iter().chain(ghost_ids.iter()).cloned().collect();
        let mut nodes = Vec::new();
        for (index, id) in ids.iter().enumerate() {
            let is_connector = random_state(&mut seed) % 3 == 0;
            if is_connector {
                nodes.push(connector_card(id, "check"));
            } else {
                nodes.push(decision_card(id, ["storage", "model", "schema"][index % 3]));
            }
        }
        let edge_count = 1 + (random_state(&mut seed) % ((node_count * 2) as u64)) as usize;
        let mut edges = Vec::new();
        for _ in 0..edge_count {
            let from = &all_ids[(random_state(&mut seed) % all_ids.len() as u64) as usize];
            let to = &all_ids[(random_state(&mut seed) % all_ids.len() as u64) as usize];
            let roll = random_state(&mut seed) % 8;
            let mut built = edge(from, to);
            built.stale = roll == 0;
            built.unpinned = roll == 1;
            built.dangling = roll == 2;
            built.cycle = roll == 3;
            edges.push(built);
            if random_state(&mut seed) % 6 == 0 {
                // Duplicate edge with different flags must still OR.
                let mut duplicate = edge(from, to);
                duplicate.cycle = true;
                edges.push(duplicate);
            }
        }
        let mut input = model(nodes, edges);
        for ghost in &ghost_ids {
            input.ghosts.insert(
                ghost.clone(),
                Ghost {
                    id: ghost.clone(),
                    short: ghost.chars().take(8).collect(),
                    pinned_by: vec!["n0".to_string()],
                },
            );
        }

        let expected = reference_condensed(&input);
        let result = layout::layout_visible(&input, &BTreeMap::new(), true);
        let mut actual: BTreeMap<(String, String), EdgeFlags> = BTreeMap::new();
        for line in &result.edges {
            assert!(
                actual
                    .insert((line.from.clone(), line.to.clone()), line.flags)
                    .is_none(),
                "case {case}: duplicate condensed edge {} -> {}",
                line.from,
                line.to
            );
        }
        assert_eq!(
            actual, expected,
            "case {case}: condensed edge/flags diverged from the reference walk"
        );
        let expected_ids: BTreeSet<String> = ids
            .iter()
            .chain(ghost_ids.iter())
            .filter(|id| {
                !input
                    .nodes
                    .get(*id)
                    .is_some_and(|node| node.kind == deccy::record::Kind::Connector)
            })
            .cloned()
            .collect();
        let actual_ids: BTreeSet<String> =
            result.cards.iter().map(|card| card.id.clone()).collect();
        assert_eq!(actual_ids, expected_ids, "case {case}: cards");
    }
}

// ---------------------------------------------------------------------------
// 4. Cluster router invariants + incremental drag geometry
// ---------------------------------------------------------------------------

fn segment_crosses_rect_strict(start: (f32, f32), end: (f32, f32), rect: &layout::Rect) -> bool {
    let min_x = start.0.min(end.0);
    let max_x = start.0.max(end.0);
    let min_y = start.1.min(end.1);
    let max_y = start.1.max(end.1);
    if (start.1 - end.1).abs() <= f32::EPSILON {
        start.1 > rect.y && start.1 < rect.bottom() && min_x.max(rect.x) < max_x.min(rect.right())
    } else if (start.0 - end.0).abs() <= f32::EPSILON {
        start.0 > rect.x && start.0 < rect.right() && min_y.max(rect.y) < max_y.min(rect.bottom())
    } else {
        // Layout routes must remain orthogonal.
        true
    }
}

#[test]
fn clustered_paths_avoid_card_interiors_and_stay_deterministic() {
    let mut seed = 0xc157_7e12_u64;
    for case in 0..30 {
        let node_count = 4 + (random_state(&mut seed) % 5) as usize;
        let ghost_count = 1 + (random_state(&mut seed) % 2) as usize;
        let ids: Vec<String> = (0..node_count).map(|i| format!("n{i}")).collect();
        let ghost_ids: Vec<String> = (0..ghost_count).map(|i| format!("g{i}")).collect();
        let all_ids: Vec<String> = ids.iter().chain(ghost_ids.iter()).cloned().collect();
        let kinds = ["storage", "model", "schema", ""];
        let mut nodes = Vec::new();
        for (index, id) in ids.iter().enumerate() {
            let connector = random_state(&mut seed) % 3 == 0;
            if connector {
                let mut node = connector_card(id, kinds[index % kinds.len()]);
                node.bad.stale = 1;
                nodes.push(node);
            } else {
                nodes.push(decision_card(id, kinds[index % kinds.len()]));
            }
        }
        let edge_count =
            1 + (random_state(&mut seed) % (((node_count + ghost_count) * 2) as u64)) as usize;
        let mut edges = Vec::new();
        for _ in 0..edge_count {
            let from = &all_ids[(random_state(&mut seed) % all_ids.len() as u64) as usize];
            let to = &all_ids[(random_state(&mut seed) % all_ids.len() as u64) as usize];
            let mut built = edge(from, to);
            if random_state(&mut seed) % 4 == 0 {
                built.cycle = true;
            }
            edges.push(built);
        }
        let mut input = model(nodes, edges);
        for ghost in &ghost_ids {
            input.ghosts.insert(
                ghost.clone(),
                Ghost {
                    id: ghost.clone(),
                    short: ghost.chars().take(8).collect(),
                    pinned_by: vec!["n0".to_string()],
                },
            );
        }

        let result = layout::layout_by_type_clusters(&input, false);
        assert_eq!(
            result,
            layout::layout_by_type_clusters(&input, false),
            "case {case}: cluster layout must be deterministic"
        );
        assert!(
            result.bounds.w.is_finite()
                && result.bounds.h.is_finite()
                && result.bounds.w > 0.0
                && result.bounds.h > 0.0,
            "case {case}: non-finite bounds {:?}",
            result.bounds
        );
        let expected_ids: BTreeSet<String> = input
            .nodes
            .keys()
            .chain(input.ghosts.keys())
            .cloned()
            .collect();
        let actual_ids: BTreeSet<String> =
            result.cards.iter().map(|card| card.id.clone()).collect();
        assert_eq!(actual_ids, expected_ids, "case {case}: cluster cards");
        assert_eq!(
            result.cards.len(),
            expected_ids.len(),
            "case {case}: duplicate cards"
        );

        for card in &result.cards {
            assert!(
                card.rect.x >= result.bounds.x - 0.01
                    && card.rect.y >= result.bounds.y - 0.01
                    && card.rect.right() <= result.bounds.right() + 0.01
                    && card.rect.bottom() <= result.bounds.bottom() + 0.01,
                "case {case}: card {} outside bounds",
                card.id
            );
        }
        for lane in &result.lanes {
            assert!(
                lane.rect.x >= result.bounds.x - 0.01
                    && lane.rect.y >= result.bounds.y - 0.01
                    && lane.rect.right() <= result.bounds.right() + 0.01
                    && lane.rect.bottom() <= result.bounds.bottom() + 0.01,
                "case {case}: lane outside bounds"
            );
        }

        let expected_edges: BTreeSet<(String, String)> = input
            .edges
            .iter()
            .map(|edge| (edge.from.clone(), edge.to.clone()))
            .collect();
        let actual_edges: BTreeSet<(String, String)> = result
            .edges
            .iter()
            .map(|edge| (edge.from.clone(), edge.to.clone()))
            .collect();
        assert_eq!(actual_edges, expected_edges, "case {case}: cluster edges");
        assert_eq!(
            result.edges.len(),
            input.edges.len(),
            "case {case}: cluster layout must keep every edge once"
        );

        let rects: BTreeMap<&str, layout::Rect> = result
            .cards
            .iter()
            .map(|card| (card.id.as_str(), card.rect))
            .collect();
        for line in &result.edges {
            let from = rects[line.from.as_str()];
            let to = rects[line.to.as_str()];
            let expected_start = (from.x + from.w * 0.5, from.bottom());
            let expected_end = (to.x + to.w * 0.5, to.y);
            assert!(
                line.start.0 == expected_start.0 && line.start.1 == expected_start.1,
                "case {case}: edge {} -> {} starts at {:?}, expected {:?}",
                line.from,
                line.to,
                line.start,
                expected_start
            );
            assert!(
                line.end.0 == expected_end.0 && line.end.1 == expected_end.1,
                "case {case}: edge {} -> {} ends at {:?}, expected {:?}",
                line.from,
                line.to,
                line.end,
                expected_end
            );
            assert!(line.path.len() >= 2, "case {case}: empty path");
            assert_eq!(line.path.first().copied(), Some(line.start));
            assert_eq!(line.path.last().copied(), Some(line.end));
            for point in &line.path {
                assert!(
                    point.0.is_finite() && point.1.is_finite(),
                    "case {case}: non-finite path point {point:?}"
                );
                assert!(
                    point.0 >= result.bounds.x - 0.01
                        && point.0 <= result.bounds.right() + 0.01
                        && point.1 >= result.bounds.y - 0.01
                        && point.1 <= result.bounds.bottom() + 0.01,
                    "case {case}: path point {point:?} outside bounds {:?}",
                    result.bounds
                );
            }
            for pair in line.path.windows(2) {
                for card in &result.cards {
                    assert!(
                        !segment_crosses_rect_strict(pair[0], pair[1], &card.rect),
                        "case {case}: edge {} -> {} segment {:?}->{:?} crosses card {} interior {:?}",
                        line.from,
                        line.to,
                        pair[0],
                        pair[1],
                        card.id,
                        card.rect
                    );
                }
            }
        }
    }
}

#[test]
fn incremental_card_move_updates_incident_edge_geometry() {
    let input = simple_chain_model();
    let mut laid_out = layout::layout_visible(&input, &BTreeMap::new(), false);
    let old_card = laid_out
        .cards
        .iter()
        .find(|card| card.id == "A")
        .expect("card A")
        .clone();
    let old_edge = laid_out
        .edges
        .iter()
        .find(|edge| edge.from == "A")
        .expect("edge out of A")
        .clone();
    let new_centre = (
        old_card.rect.x + old_card.rect.w * 0.5 + 120.0,
        old_card.rect.y + old_card.rect.h * 0.5 + 12.0,
    );

    assert!(layout::move_card_incremental(
        &mut laid_out,
        "A",
        new_centre
    ));

    let moved = laid_out
        .cards
        .iter()
        .find(|card| card.id == "A")
        .expect("card A");
    assert!((moved.rect.x + moved.rect.w * 0.5 - new_centre.0).abs() < 0.01);
    assert!((moved.rect.y + moved.rect.h * 0.5 - new_centre.1).abs() < 0.01);
    assert!(
        laid_out.bounds.x <= moved.rect.x
            && laid_out.bounds.y <= moved.rect.y
            && laid_out.bounds.right() >= moved.rect.right()
            && laid_out.bounds.bottom() >= moved.rect.bottom(),
        "bounds must include the moved card: {:?} vs {:?}",
        laid_out.bounds,
        moved.rect
    );
    let target = laid_out
        .cards
        .iter()
        .find(|card| card.id == "B")
        .expect("card B");
    let expected_start = (moved.rect.x + moved.rect.w * 0.5, moved.rect.bottom());
    let expected_end = (target.rect.x + target.rect.w * 0.5, target.rect.y);
    let edge = laid_out
        .edges
        .iter()
        .find(|edge| edge.from == "A" && edge.to == "B")
        .expect("edge A -> B");
    assert!(
        (edge.start.0 - expected_start.0).abs() < 0.01
            && (edge.start.1 - expected_start.1).abs() < 0.01,
        "incident edge start stayed at {:?}, expected moved card attachment {:?}",
        edge.start,
        expected_start
    );
    assert!(
        (edge.end.0 - expected_end.0).abs() < 0.01 && (edge.end.1 - expected_end.1).abs() < 0.01,
        "incident edge end changed unexpectedly: {:?} vs {:?}",
        edge.end,
        expected_end
    );
    assert!(
        edge.c1 != old_edge.c1 && edge.c2 != old_edge.c2,
        "incident edge controls stayed stale after the card moved: c1 {:?}, c2 {:?}",
        edge.c1,
        edge.c2
    );
}

#[test]
fn released_drag_layout_matches_layout_with() {
    let input = simple_chain_model();
    let laid_out = layout::layout_visible(&input, &BTreeMap::new(), false);
    let card = laid_out
        .cards
        .iter()
        .find(|card| card.id == "B")
        .expect("card B");
    let centre = (
        card.rect.x + card.rect.w * 0.5 + 60.0,
        card.rect.y + card.rect.h * 0.5 + 40.0,
    );
    let positions = BTreeMap::from([("B".to_string(), centre)]);
    let all_visible: BTreeSet<String> = input
        .nodes
        .keys()
        .chain(input.ghosts.keys())
        .cloned()
        .collect();
    let released = layout::layout_visible_with(&input, &positions, false, &all_visible);
    let expected = layout::layout_with(&input, &positions);
    assert_eq!(released, expected, "release rebuild must match layout_with");
}

// ---------------------------------------------------------------------------
// 5. Cache/read helpers kept honest: repeated reads return the same values
// ---------------------------------------------------------------------------

#[test]
fn derived_history_reads_are_stable_and_rc_shared() {
    let view = history_chain_view();
    let dag = view.dag();
    let a = view.range_edges(&dag);
    let b = view.range_edges(&dag);
    assert!(std::rc::Rc::ptr_eq(&a, &b));
    let branches_a = view.branches();
    let branches_b = view.branches();
    assert!(std::rc::Rc::ptr_eq(&branches_a, &branches_b));
    let states_a = view.contributed_state(&dag);
    let states_b = view.contributed_state(&dag);
    assert!(std::rc::Rc::ptr_eq(&states_a, &states_b));
}

// ---------------------------------------------------------------------------
// 4b. Judge-added: incremental drag with multiple incident edges, back edges
// and condensed hide-connectors routing
// ---------------------------------------------------------------------------

fn layout_matches_after_move(model: &Model, id: &str, centre: (f32, f32), hide: bool) -> bool {
    let base = layout::layout_visible(model, &BTreeMap::new(), hide);
    let mut incremental = base.clone();
    assert!(layout::move_card_incremental(&mut incremental, id, centre));
    let positions = BTreeMap::from([(id.to_string(), centre)]);
    let expected = layout::layout_visible(model, &positions, hide);
    if incremental == expected {
        return true;
    }
    eprintln!("incremental != expected for moved {id} hide={hide}");
    for (a, b) in incremental.edges.iter().zip(expected.edges.iter()) {
        if a != b {
            eprintln!(
                "  edge {}->{} incremental {:?}\n              expected    {:?}",
                a.from, a.to, a, b
            );
        }
    }
    if incremental.bounds != expected.bounds {
        eprintln!(
            "  bounds incremental {:?} expected {:?}",
            incremental.bounds, expected.bounds
        );
    }
    false
}

#[test]
fn incremental_move_multiple_incident_edges_incoming_and_outgoing_matches_full() {
    let input = model(
        vec![
            decision_card("A", "storage"),
            decision_card("D", "storage"),
            decision_card("B", "model"),
            decision_card("C", "schema"),
            decision_card("E", "schema"),
        ],
        vec![
            edge("A", "B"),
            edge("D", "B"),
            edge("B", "C"),
            edge("B", "E"),
        ],
    );
    let base = layout::layout_visible(&input, &BTreeMap::new(), false);
    let b = base
        .cards
        .iter()
        .find(|card| card.id == "B")
        .expect("B")
        .rect;
    let centre = (b.x + b.w * 0.5 + 77.0, b.y + b.h * 0.5 + 33.0);
    assert!(
        layout_matches_after_move(&input, "B", centre, false),
        "moving B with two incoming and two outgoing edges must match a full rebuild"
    );
}

#[test]
fn incremental_move_back_edge_and_cycle_matches_full() {
    let mut back = edge("C", "B");
    back.cycle = false;
    let input = model(
        vec![
            decision_card("A", "storage"),
            decision_card("B", "model"),
            decision_card("C", "schema"),
        ],
        vec![edge("A", "B"), edge("B", "C"), back],
    );
    let base = layout::layout_visible(&input, &BTreeMap::new(), false);
    let b = base
        .cards
        .iter()
        .find(|card| card.id == "B")
        .expect("B")
        .rect;
    let centre = (b.x + b.w * 0.5 - 55.0, b.y + b.h * 0.5 + 22.0);
    assert!(
        layout_matches_after_move(&input, "B", centre, false),
        "moving B with a back edge incident to it must match a full rebuild"
    );

    let mut cycle = edge("C", "A");
    cycle.cycle = true;
    let input = model(
        vec![
            decision_card("A", "storage"),
            decision_card("B", "model"),
            decision_card("C", "schema"),
        ],
        vec![edge("A", "B"), edge("B", "C"), cycle],
    );
    let base = layout::layout_visible(&input, &BTreeMap::new(), false);
    let a = base
        .cards
        .iter()
        .find(|card| card.id == "A")
        .expect("A")
        .rect;
    let centre = (a.x + a.w * 0.5 + 90.0, a.y + a.h * 0.5 + 15.0);
    assert!(
        layout_matches_after_move(&input, "A", centre, false),
        "moving A with a cycle edge incident to it must match a full rebuild"
    );
}

#[test]
fn incremental_move_condensed_hide_connectors_matches_full() {
    let input = model(
        vec![
            decision_card("A", "storage"),
            connector_card("X", "check"),
            decision_card("B", "model"),
            decision_card("C", "schema"),
        ],
        vec![
            edge("A", "B"),
            edge("B", "C"),
            edge("A", "X"),
            edge("X", "C"),
        ],
    );
    let base = layout::layout_visible(&input, &BTreeMap::new(), true);
    let detoured = base
        .edges
        .iter()
        .find(|line| line.from == "A" && line.to == "C")
        .expect("condensed A->C edge");
    assert!(
        detoured.c1.0 != detoured.c2.0 || detoured.c1.0 != detoured.start.0,
        "fixture must produce a detoured condensed forward edge: {detoured:?}"
    );
    let a = base
        .cards
        .iter()
        .find(|card| card.id == "A")
        .expect("A")
        .rect;
    // Move A far to the right so the straight midpoint route clears B: a full
    // rebuild un-detours A->C, so the incremental move must un-detour too.
    let centre = (a.x + a.w * 0.5 + 500.0, a.y + a.h * 0.5 + 10.0);
    assert!(
        layout_matches_after_move(&input, "A", centre, true),
        "moving a condensed forward edge endpoint must match route_edges"
    );
}

#[test]
fn incremental_move_grouped_layout_is_untouched() {
    let input = simple_chain_model();
    let mut grouped = layout::layout_by_type(&input, false);
    let before_edges = grouped.edges.clone();
    let before_lanes = grouped.lanes.clone();
    let b = grouped
        .cards
        .iter()
        .find(|card| card.id == "B")
        .expect("B")
        .rect;
    let centre = (b.x + b.w * 0.5 + 40.0, b.y + b.h * 0.5 + 25.0);
    assert!(layout::move_card_incremental(&mut grouped, "B", centre));
    assert_eq!(
        grouped.edges, before_edges,
        "grouped edge routing must stay untouched"
    );
    assert_eq!(
        grouped.lanes, before_lanes,
        "grouped lanes must stay untouched"
    );
    let moved = grouped.cards.iter().find(|card| card.id == "B").expect("B");
    assert!((moved.rect.x + moved.rect.w * 0.5 - centre.0).abs() < 0.01);
    assert!((moved.rect.y + moved.rect.h * 0.5 - centre.1).abs() < 0.01);
}

// ---------------------------------------------------------------------------
// 4c. Judge-added: loading state, condensed channels, self/back siblings and
// randomized incremental equivalence
// ---------------------------------------------------------------------------

fn stale_result(
    from: crate::diff_engine::DiffSide,
    to: crate::diff_engine::DiffSide,
) -> crate::diff_engine::DiffResult {
    let mut result = crate::diff_engine::from_snapshots(
        from,
        to,
        &deccy::diff::Snapshot::new(),
        &deccy::diff::Snapshot::new(),
    );
    result
        .marks
        .insert("stale-node".to_string(), crate::diff_engine::Mark::Changed);
    result
}

#[test]
fn diff_loading_state_clears_stale_artifacts_and_keeps_basis_consistent() {
    use crate::app_state::{TextDiffStatus, TextDiffView};
    use crate::diff_engine::DiffSide;

    let mut state = AppState::default();
    state.root = std::path::PathBuf::from("/nonexistent-deccy-gui-stage1a-loading-root");
    state.model = Some(simple_chain_model());
    // A real waker makes start_diff_compute hand the comparison to a background
    // worker, so the cleared loading state is observable before any answer lands.
    state.waker = Some(std::sync::Arc::new(|| {}));
    state.diff.open = true;

    let stale_text = TextDiffView {
        title: "rationale".to_string(),
        path: "rationale/A.md".to_string(),
        node: "A".to_string(),
        from: DiffSide::WorkingTree,
        to: DiffSide::Revision("r-old".to_string()),
        status: TextDiffStatus::Loading,
        wrap: false,
    };
    let wrong_model = model(
        vec![decision_card("X", "storage"), decision_card("Y", "model")],
        vec![edge("X", "Y")],
    );

    // 1. Recomputing while on a revision basis: every stale artifact goes away,
    // and the canvas shows no model/marks while the answer is in flight.
    state.diff.from = DiffSide::WorkingTree;
    state.diff.to = DiffSide::Revision("r-old".to_string());
    state.diff.loading = false;
    state.diff.error = Some("old error".to_string());
    state.diff.result = Some(stale_result(
        DiffSide::WorkingTree,
        DiffSide::Revision("r-old".to_string()),
    ));
    state.diff.display_model = Some(wrong_model.clone());
    state.diff.selected = Some("A".to_string());
    state.diff.text = Some(stale_text.clone());
    crate::background::start_diff_compute(&mut state);

    assert!(state.diff.loading, "new comparison must be marked loading");
    assert!(
        state.diff.result.is_none(),
        "stale result survived recompute"
    );
    assert!(
        state.diff.display_model.is_none(),
        "stale display model survived recompute"
    );
    assert!(
        state.diff.selected.is_none(),
        "stale selected node survived recompute"
    );
    assert!(
        state.diff.text.is_none(),
        "stale text viewer survived recompute"
    );
    assert!(state.diff.error.is_none(), "stale error survived recompute");
    assert!(
        state.active_result().is_none(),
        "stale marks still paint while loading"
    );
    assert!(
        state.active_text().is_none(),
        "stale text still paints while loading"
    );
    assert!(
        state.active_model().is_none(),
        "revision basis while loading must not fall back to the working tree or the stale display model"
    );
    assert_eq!(
        state.basis(),
        crate::app_state::Basis::Revision("r-old".to_string())
    );
    assert!(!state.shows_working_tree());
    assert!(state.on_revision_basis());
    assert!(
        !state.can_mutate(),
        "revision-basis actions must stay withheld while loading"
    );

    // 2. Switching to the working tree side while loading: no stale display model
    // or marks remain, and the basis/can_mutate predicates agree with the new side.
    state.diff.to = DiffSide::WorkingTree;
    state.diff.result = Some(stale_result(
        DiffSide::WorkingTree,
        DiffSide::Revision("r-old".to_string()),
    ));
    state.diff.display_model = Some(wrong_model.clone());
    state.diff.selected = Some("A".to_string());
    state.diff.text = Some(stale_text.clone());
    crate::background::start_diff_compute(&mut state);

    assert!(state.diff.loading);
    assert!(state.diff.result.is_none());
    assert!(state.diff.display_model.is_none());
    assert!(state.diff.selected.is_none());
    assert!(state.diff.text.is_none());
    assert!(state.active_result().is_none());
    assert!(state.active_text().is_none());
    let shown = state
        .active_model()
        .expect("working-tree basis shows the working model while loading");
    assert_eq!(
        shown.order,
        vec!["A".to_string(), "B".to_string(), "C".to_string()],
        "working-tree basis must show the working model, not the stale display model"
    );
    assert_eq!(state.basis(), crate::app_state::Basis::WorkingTree);
    assert!(state.shows_working_tree());
    assert_eq!(state.can_mutate(), state.history.allows_mutation());
    assert!(!state.on_revision_basis());

    // 3. Switching back from the working tree to a revision side while loading
    // again withholds actions and drops the working model from the canvas.
    state.diff.to = DiffSide::Revision("r-new".to_string());
    state.diff.result = Some(stale_result(
        DiffSide::WorkingTree,
        DiffSide::Revision("r-old".to_string()),
    ));
    state.diff.display_model = Some(simple_chain_model());
    state.diff.selected = Some("B".to_string());
    state.diff.text = Some(stale_text);
    crate::background::start_diff_compute(&mut state);

    assert!(state.diff.loading);
    assert!(state.diff.result.is_none());
    assert!(state.diff.display_model.is_none());
    assert!(state.diff.selected.is_none());
    assert!(state.diff.text.is_none());
    assert!(state.active_result().is_none());
    assert!(state.active_model().is_none());
    assert_eq!(
        state.basis(),
        crate::app_state::Basis::Revision("r-new".to_string())
    );
    assert!(state.on_revision_basis());
    assert!(
        !state.can_mutate(),
        "revision-basis actions must be withheld while loading"
    );
    assert!(
        state.awaiting_diff_model(),
        "a loading revision comparison must paint a loading note, not the empty state"
    );
}

#[test]
fn awaiting_diff_model_is_false_for_a_missing_store_or_an_answered_revision() {
    use crate::diff_engine::DiffSide;

    let mut state = AppState::default();
    assert!(
        !state.awaiting_diff_model(),
        "no loaded store is an empty state, not a loading diff"
    );
    state.model = Some(simple_chain_model());
    state.diff.open = true;
    state.diff.to = DiffSide::Revision("r-old".to_string());
    state.diff.loading = true;
    // No answered display model: Compare's revision basis is still loading.
    assert!(state.awaiting_diff_model());

    state.diff.loading = false;
    state.diff.display_model = Some(simple_chain_model());
    assert!(
        !state.awaiting_diff_model(),
        "once the revision answer arrives the graph has a model to paint"
    );
}

#[test]
fn incremental_move_clears_condensed_detour_when_obstacle_moves_away_and_restores_it() {
    // A(rank 0) -> B(rank 1) -> C(rank 2), plus hidden connector X condensing to A -> C.
    let input = model(
        vec![
            decision_card("A", "storage"),
            connector_card("X", "check"),
            decision_card("B", "model"),
            decision_card("C", "schema"),
        ],
        vec![
            edge("A", "B"),
            edge("B", "C"),
            edge("A", "X"),
            edge("X", "C"),
        ],
    );
    let base = layout::layout_visible(&input, &BTreeMap::new(), true);
    let b_rect = base
        .cards
        .iter()
        .find(|card| card.id == "B")
        .expect("B")
        .rect;
    let a_rect = base
        .cards
        .iter()
        .find(|card| card.id == "A")
        .expect("A")
        .rect;
    let c_rect = base
        .cards
        .iter()
        .find(|card| card.id == "C")
        .expect("C")
        .rect;

    let condensed_is_detoured = |layout: &layout::Layout| {
        let line = layout
            .edges
            .iter()
            .find(|edge| edge.from == "A" && edge.to == "C")
            .expect("condensed A->C edge");
        // Straight route puts both controls at (start.x, middle) and (end.x, middle).
        !(line.c1.0 == line.start.0 && line.c1.1 == line.c2.1 && line.c2.0 == line.end.0)
    };
    assert!(
        condensed_is_detoured(&base),
        "fixture must start with A->C detoured around B"
    );

    // Move the middle obstacle far away: incremental must un-detour exactly like
    // the full rebuild, and the edge must become straight.
    let mut incremental = base.clone();
    let far = (
        b_rect.x + b_rect.w * 0.5 + 6000.0,
        b_rect.y + b_rect.h * 0.5,
    );
    assert!(layout::move_card_incremental(&mut incremental, "B", far));
    let mut positions = BTreeMap::from([("B".to_string(), far)]);
    let expected = layout::layout_visible(&input, &positions, true);
    assert_eq!(
        incremental, expected,
        "moving obstacle away must match full layout"
    );
    assert!(
        !condensed_is_detoured(&incremental),
        "moving the obstacle away must clear the condensed detour: {:?}",
        incremental.edges
    );

    // Start from the obstacle-away layout and move it back into the path:
    // incremental must detour again and match a full rebuild.
    let mut back = incremental.clone();
    let back_centre = (b_rect.x + b_rect.w * 0.5, b_rect.y + b_rect.h * 0.5);
    assert!(layout::move_card_incremental(&mut back, "B", back_centre));
    positions.insert("B".to_string(), back_centre);
    let expected_back = layout::layout_visible(&input, &positions, true);
    assert_eq!(
        back, expected_back,
        "moving obstacle back must match full layout"
    );
    assert!(
        condensed_is_detoured(&back),
        "moving the obstacle back into the route must re-detour: {:?}",
        back.edges
    );

    // Moving the endpoint C far left/right also matches full routing.
    for dx in [-700.0_f32, 700.0] {
        let mut moved = base.clone();
        let centre = (
            c_rect.x + c_rect.w * 0.5 + dx,
            c_rect.y + c_rect.h * 0.5 + 14.0,
        );
        assert!(layout::move_card_incremental(&mut moved, "C", centre));
        let expected =
            layout::layout_visible(&input, &BTreeMap::from([("C".to_string(), centre)]), true);
        assert_eq!(moved, expected, "moving C by {dx} must match full layout");
    }
    let _ = a_rect;
}

#[test]
fn incremental_move_condensed_far_right_and_left_obstacle_channels_match_full() {
    // A(rank 0) -> B(rank 1) -> C(rank 2) -> D(rank 3), plus hidden connector X
    // condensing the multi-rank A -> D arrow through B and C.
    let input = model(
        vec![
            decision_card("A", "storage"),
            connector_card("X", "check"),
            decision_card("B", "model"),
            decision_card("C", "schema"),
            decision_card("D", "storage"),
        ],
        vec![
            edge("A", "B"),
            edge("B", "C"),
            edge("C", "D"),
            edge("A", "X"),
            edge("X", "D"),
        ],
    );
    let base = layout::layout_visible(&input, &BTreeMap::new(), true);
    let b_rect = base
        .cards
        .iter()
        .find(|card| card.id == "B")
        .expect("B")
        .rect;
    let a_rect = base
        .cards
        .iter()
        .find(|card| card.id == "A")
        .expect("A")
        .rect;

    for name in ["B", "A"] {
        let rect = if name == "B" { b_rect } else { a_rect };
        for dx in [2500.0_f32, -2500.0] {
            let mut moved = base.clone();
            let centre = (rect.x + rect.w * 0.5 + dx, rect.y + rect.h * 0.5 + 11.0);
            assert!(layout::move_card_incremental(&mut moved, name, centre));
            let expected =
                layout::layout_visible(&input, &BTreeMap::from([(name.to_string(), centre)]), true);
            assert_eq!(
                moved, expected,
                "moving {name} by dx={dx} must match full condensed routing"
            );
            // The detour controls must still be coherent: identical x for the
            // channel, or the straight route.
            let line = moved
                .edges
                .iter()
                .find(|edge| edge.from == "A" && edge.to == "D")
                .expect("condensed A->D edge");
            assert!(
                line.c1 == line.c2 || (line.c1.0 == line.start.0 && line.c2.0 == line.end.0),
                "unexpected condensed control points: {line:?}"
            );
        }
    }
}

#[test]
fn incremental_move_self_and_back_edge_sibling_offsets_match_full() {
    let mut first_back = edge("C", "B");
    first_back.stale = true;
    let mut second_back = edge("C", "B");
    second_back.cycle = true;
    let self_edge = edge("A", "A");
    let input = model(
        vec![
            decision_card("A", "storage"),
            decision_card("B", "model"),
            decision_card("C", "schema"),
            decision_card("D", "storage"),
            decision_card("E", "schema"),
        ],
        vec![
            edge("A", "B"),
            edge("B", "C"),
            edge("C", "D"),
            edge("D", "E"),
            first_back,
            second_back,
            self_edge,
            edge("B", "B"),
            edge("D", "B"),
        ],
    );
    let base = layout::layout_visible(&input, &BTreeMap::new(), false);
    let c_rect = base
        .cards
        .iter()
        .find(|card| card.id == "C")
        .expect("C")
        .rect;
    let b_rect = base
        .cards
        .iter()
        .find(|card| card.id == "B")
        .expect("B")
        .rect;
    let a_rect = base
        .cards
        .iter()
        .find(|card| card.id == "A")
        .expect("A")
        .rect;

    // Move C far left and far right of B so the back-edge sign flips while two
    // same-(rank,rank) siblings share the (2,1) slot; move A to reposition the
    // self-loop card; move B to shift the shared back-edge targets.
    let moves = [
        ("C", (c_rect.x - 500.0, c_rect.y + c_rect.h * 0.5 + 17.0)),
        ("C", (c_rect.x + 900.0, c_rect.y + c_rect.h * 0.5 + 23.0)),
        (
            "A",
            (
                a_rect.x + a_rect.w * 0.5 + 130.0,
                a_rect.y + a_rect.h * 0.5 + 45.0,
            ),
        ),
        (
            "B",
            (
                b_rect.x + b_rect.w * 0.5 - 320.0,
                b_rect.y + b_rect.h * 0.5 + 9.0,
            ),
        ),
    ];
    let mut incremental = base.clone();
    let mut positions = BTreeMap::new();
    for (id, centre) in moves {
        assert!(layout::move_card_incremental(&mut incremental, id, centre));
        positions.insert(id.to_string(), centre);
        let expected = layout::layout_visible(&input, &positions, false);
        assert_eq!(
            incremental, expected,
            "sequential move of {id} must keep self/back sibling offsets matched to full rebuild"
        );
    }
    // The duplicate back edges must remain two distinct sibling offsets even
    // after the sign flips and target moves.
    let back_edges: Vec<_> = incremental
        .edges
        .iter()
        .filter(|edge| edge.from == "C" && edge.to == "B")
        .collect();
    assert_eq!(back_edges.len(), 2, "duplicate back edges must both remain");
    assert_ne!(
        back_edges[0].c1, back_edges[1].c1,
        "sibling back edges must keep distinct control offsets after moves"
    );
}

#[test]
fn incremental_move_matches_full_on_random_graphs() {
    let mut seed = 0x1a5e_c0de_1234_5678_u64;
    for case in 0..70 {
        let node_count = 3 + (random_state(&mut seed) % 5) as usize;
        let ghost_count = (random_state(&mut seed) % 2) as usize;
        let ids: Vec<String> = (0..node_count).map(|i| format!("n{i}")).collect();
        let ghost_ids: Vec<String> = (0..ghost_count).map(|i| format!("g{i}")).collect();
        let all_ids: Vec<String> = ids.iter().chain(ghost_ids.iter()).cloned().collect();
        let mut nodes = Vec::new();
        for (index, id) in ids.iter().enumerate() {
            let connector = random_state(&mut seed) % 3 == 0;
            if connector {
                nodes.push(connector_card(id, ["check", "model"][index % 2]));
            } else {
                nodes.push(decision_card(id, ["storage", "model", "schema"][index % 3]));
            }
        }
        let edge_count = 1 + (random_state(&mut seed) % ((node_count * 2 + 2) as u64)) as usize;
        let mut edges = Vec::new();
        for _ in 0..edge_count {
            let from = &all_ids[(random_state(&mut seed) % all_ids.len() as u64) as usize];
            let to = &all_ids[(random_state(&mut seed) % all_ids.len() as u64) as usize];
            let mut built = edge(from, to);
            let roll = random_state(&mut seed) % 8;
            built.stale = roll == 0;
            built.unpinned = roll == 1;
            built.dangling = roll == 2;
            built.cycle = roll == 3 || roll == 4;
            edges.push(built);
        }
        let mut input = model(nodes, edges);
        for ghost in &ghost_ids {
            input.ghosts.insert(
                ghost.clone(),
                Ghost {
                    id: ghost.clone(),
                    short: ghost.chars().take(8).collect(),
                    pinned_by: vec!["n0".to_string()],
                },
            );
        }
        let hide = random_state(&mut seed) % 2 == 0;
        let mut incremental = layout::layout_visible(&input, &BTreeMap::new(), hide);
        if incremental.cards.is_empty() {
            continue;
        }
        let mut positions = BTreeMap::new();
        for step in 0..3 {
            let card_ids: Vec<String> = incremental
                .cards
                .iter()
                .map(|card| card.id.clone())
                .collect();
            let id = card_ids[(random_state(&mut seed) % card_ids.len() as u64) as usize].clone();
            let card = incremental
                .cards
                .iter()
                .find(|card| card.id == id)
                .expect("chosen card");
            let dx = (random_state(&mut seed) % 1400) as f32 - 700.0;
            let dy = (random_state(&mut seed) % 800) as f32 - 400.0;
            let centre = (
                card.rect.x + card.rect.w * 0.5 + dx,
                card.rect.y + card.rect.h * 0.5 + dy,
            );
            assert!(
                layout::move_card_incremental(&mut incremental, &id, centre),
                "case {case} step {step}: move of {id} returned false"
            );
            positions.insert(id.clone(), centre);
            let expected = layout::layout_visible(&input, &positions, hide);
            if incremental != expected {
                eprintln!(
                    "case {case} step {step}: hide={hide} moved {id} to {centre:?}; positions={positions:?}"
                );
                for (a, b) in incremental.edges.iter().zip(expected.edges.iter()) {
                    if a != b {
                        eprintln!("  incremental {:?}\n  expected    {:?}", a, b);
                    }
                }
                assert_eq!(
                    incremental, expected,
                    "case {case} step {step}: incremental diverged from full layout"
                );
            }
        }
    }
}

#[test]
fn filter_layout_preserves_the_condensed_flag() {
    let input = model(
        vec![
            decision_card("A", "storage"),
            connector_card("X", "check"),
            decision_card("B", "model"),
        ],
        vec![edge("A", "X"), edge("X", "B")],
    );
    let condensed = layout::layout_visible(&input, &BTreeMap::new(), true);
    assert!(
        condensed.condensed,
        "hide=true layout must record condensed"
    );
    let filtered = layout::filter_layout(
        &condensed,
        &BTreeSet::from(["A".to_string(), "B".to_string()]),
    );
    assert!(
        filtered.condensed,
        "filter_layout must preserve condensed=true"
    );
    assert_eq!(filtered.edges.len(), 1, "condensed edge A->B must survive");

    let plain = layout::layout_visible(&input, &BTreeMap::new(), false);
    assert!(
        !plain.condensed,
        "hide=false layout must record condensed=false"
    );
    let plain_filtered =
        layout::filter_layout(&plain, &BTreeSet::from(["A".to_string(), "B".to_string()]));
    assert!(
        !plain_filtered.condensed,
        "filter_layout must preserve condensed=false"
    );
    // With connectors visible A->X->B has no direct A->B edge to survive filtering.
    assert!(
        plain_filtered
            .edges
            .iter()
            .all(|edge| edge.from != "A" || edge.to != "B"),
        "uncondensed layout must not invent a direct A->B edge after filtering"
    );
}
