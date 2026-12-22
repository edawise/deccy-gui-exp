//! RED tests for the expandable decision graph (view-only; no store-format change).
//!
//! Intended pure API to implement in `src/expansion.rs` (declared `mod expansion;` in
//! `main.rs`):
//!
//! ```rust
//! pub struct ExpansionState; // session-only set of expanded decision ids
//! impl ExpansionState {
//!     pub fn new() -> Self;
//!     pub fn is_expanded(&self, id: &str) -> bool;
//!     pub fn expanded(&self) -> &std::collections::BTreeSet<String>;
//!     /// No-op (returns false) unless `id` is an expandable real decision.
//!     pub fn expand(&mut self, model: &Model, id: &str) -> bool;
//!     /// Removes only `id`'s flag; true iff it was present.
//!     pub fn collapse(&mut self, id: &str) -> bool;
//!     /// Flips an expandable decision; no-op (false) for connectors, ghosts,
//!     /// unknown ids and decisions with no neighbours at all.
//!     pub fn toggle(&mut self, model: &Model, id: &str) -> bool;
//!     pub fn expand_all(&mut self, model: &Model); // every expandable decision
//!     pub fn collapse_all(&mut self);
//!     /// Retain flags only for ids that are still real decisions in `model`.
//!     pub fn prune(&mut self, model: &Model);
//! }
//! /// Directed premise -> conclusion links through zero or more connectors.
//! pub fn decision_links(model: &Model) -> BTreeSet<(String, String)>;
//! pub fn decision_neighbours(model: &Model, id: &str) -> BTreeSet<String>;
//! /// Ghost endpoints reached from `id` by a connector-only path, either direction.
//! pub fn ghost_neighbours(model: &Model, id: &str) -> BTreeSet<String>;
//! pub fn is_expandable(model: &Model, id: &str) -> bool;
//! /// Decisions with no incoming decision link, plus the lowest id of every
//! /// undirected decision-link component that has none (pure cycles etc.).
//! pub fn root_decisions(model: &Model) -> BTreeSet<String>;
//! pub fn visible_decisions(model: &Model, state: &ExpansionState) -> BTreeSet<String>;
//! /// Decisions plus (unless hidden) connectors on paths between visible
//! /// decisions, and connector/ghost leaves revealed by a visible expanded
//! /// decision. Ghosts are never in `visible_decisions`.
//! pub fn visible_nodes(model: &Model, state: &ExpansionState, hide_connectors: bool)
//!     -> BTreeSet<String>;
//! /// Diff mode ignores expansion: every real node (minus connectors when
//! /// hidden) and every ghost.
//! pub fn effective_visible_nodes(model: &Model, state: &ExpansionState,
//!     hide_connectors: bool, diff_active: bool) -> BTreeSet<String>;
//! /// Copy of `state` additionally expanded along a deterministic (sorted-BFS)
//! /// path from a root to each reachable target; `state` itself is unchanged.
//! pub fn reveal_for_search(model: &Model, state: &ExpansionState,
//!     targets: &BTreeSet<String>) -> ExpansionState;
//! ```
//!
//! Intended layout API in `src/layout.rs`: `layout_visible_with`,
//! `layout_by_type_with_visible`, `layout_by_type_clusters_with_visible`, each
//! taking the full visible-id set (`visible_nodes`/`effective_visible_nodes`)
//! and drawing exactly those cards/edges/lanes — no hidden cards, phantom
//! ranks, empty lanes or edges to hidden endpoints.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;

use deccy::record::Kind;

use crate::expansion::{
    decision_links, decision_neighbours, effective_visible_nodes, ghost_neighbours, is_expandable,
    reveal_for_search, root_decisions, visible_decisions, visible_nodes, ExpansionState,
};
use crate::layout::{
    layout_by_type_clusters_with_visible, layout_by_type_with_visible, layout_visible_with,
};
use crate::model::{Badness, Counts, End, Ghost, VisEdge, VisNode};

// ---- synthetic model helpers (mirroring layout.rs test style) ----

fn decision(id: &str, kind_type: &str) -> VisNode {
    VisNode {
        id: id.to_string(),
        short: id.to_string(),
        kind: Kind::Decision,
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

fn connector(id: &str, kind_type: &str) -> VisNode {
    let mut node = decision(id, kind_type);
    node.kind = Kind::Connector;
    node
}

fn edge(from: &str, to: &str) -> VisEdge {
    edge_flags(from, to, false)
}

fn edge_flags(from: &str, to: &str, stale: bool) -> VisEdge {
    VisEdge {
        from: from.to_string(),
        to: to.to_string(),
        ends: vec![End::Head],
        stale,
        unpinned: false,
        cycle: false,
        dangling: false,
    }
}

fn ghost(id: &str) -> Ghost {
    Ghost {
        id: id.to_string(),
        short: id.to_string(),
        pinned_by: Vec::new(),
    }
}

fn model(nodes: Vec<VisNode>, edges: Vec<VisEdge>, ghosts: Vec<Ghost>) -> crate::model::Model {
    let mut order: Vec<String> = nodes.iter().map(|node| node.id.clone()).collect();
    order.sort();
    crate::model::Model {
        root: std::path::PathBuf::from("/unused"),
        vcs: deccy::vcs::Backend::None,
        nodes: nodes
            .into_iter()
            .map(|node| (node.id.clone(), node))
            .collect(),
        order,
        edges,
        ghosts: ghosts.into_iter().map(|g| (g.id.clone(), g)).collect(),
        findings: Vec::new(),
        counts: Counts::default(),
        conflicts: crate::conflicts::ConflictState::NoVcs,
    }
}

fn set(items: &[&str]) -> BTreeSet<String> {
    items.iter().map(|item| item.to_string()).collect()
}

fn pairs(items: &[(&str, &str)]) -> BTreeSet<(String, String)> {
    items
        .iter()
        .map(|(from, to)| (from.to_string(), to.to_string()))
        .collect()
}

/// A->k1->B->k2->C plus isolated D. Roots A,D.
fn chain_model() -> crate::model::Model {
    model(
        vec![
            decision("a", "text"),
            decision("b", "text"),
            decision("c", "text"),
            decision("d", "text"),
            connector("k1", "non-contradiction"),
            connector("k2", "non-contradiction"),
        ],
        vec![
            edge("a", "k1"),
            edge("k1", "b"),
            edge("b", "k2"),
            edge("k2", "c"),
        ],
        vec![],
    )
}

/// Expand each id in order (setup sugar; these are all expandable decisions).
fn expanded(model: &crate::model::Model, ids: &[&str]) -> ExpansionState {
    let mut state = ExpansionState::new();
    for id in ids {
        assert!(state.expand(model, id), "setup: {id} should be expandable");
    }
    state
}

// ---- decision links through connectors ----

#[test]
fn expansion_decision_links_go_through_connectors_and_chains() {
    let m = chain_model();
    assert_eq!(
        decision_links(&m),
        pairs(&[("a", "b"), ("b", "c")]),
        "a premise is linked to its conclusion through the connector, not to it"
    );
    assert_eq!(decision_neighbours(&m, "b"), set(&["a", "c"]));
    assert_eq!(decision_neighbours(&m, "a"), set(&["b"]));

    // Zero connectors: a direct decision -> decision edge is a link too.
    let direct = model(
        vec![decision("a", "text"), decision("b", "text")],
        vec![edge("a", "b")],
        vec![],
    );
    assert_eq!(decision_links(&direct), pairs(&[("a", "b")]));

    // Connector chain: a -> k1 -> k2 -> b collapses to the single link a -> b.
    let chained = model(
        vec![
            decision("a", "text"),
            decision("b", "text"),
            connector("k1", "x"),
            connector("k2", "x"),
        ],
        vec![edge("a", "k1"), edge("k1", "k2"), edge("k2", "b")],
        vec![],
    );
    assert_eq!(decision_links(&chained), pairs(&[("a", "b")]));
    let state = expanded(&chained, &["a"]);
    assert_eq!(
        visible_nodes(&chained, &state, false),
        set(&["a", "b", "k1", "k2"]),
        "every connector on the revealed link is visible"
    );
}

#[test]
fn expansion_co_premises_are_not_directly_adjacent() {
    // a,b both premises of k; k concludes c. a and b must not become neighbours.
    let m = model(
        vec![
            decision("a", "text"),
            decision("b", "text"),
            decision("c", "text"),
            connector("k", "non-contradiction"),
        ],
        vec![edge("a", "k"), edge("b", "k"), edge("k", "c")],
        vec![],
    );
    assert_eq!(decision_links(&m), pairs(&[("a", "c"), ("b", "c")]));
    assert_eq!(
        decision_neighbours(&m, "a"),
        set(&["c"]),
        "no a-b co-premise adjacency"
    );
    assert_eq!(decision_neighbours(&m, "c"), set(&["a", "b"]));
    assert_eq!(root_decisions(&m), set(&["a", "b"]));
}

#[test]
fn expansion_connector_cycles_terminate_without_inventing_links() {
    // a -> k1 -> k2 -> k1 ... -> b : cycle among connectors, still reaches b.
    let m = model(
        vec![
            decision("a", "text"),
            decision("b", "text"),
            connector("k1", "x"),
            connector("k2", "x"),
        ],
        vec![
            edge("a", "k1"),
            edge("k1", "k2"),
            edge("k2", "k1"),
            edge("k2", "b"),
        ],
        vec![],
    );
    assert_eq!(decision_links(&m), pairs(&[("a", "b")]));

    // A connector cycle with no decision exit yields no link (and terminates).
    let dead = model(
        vec![
            decision("a", "text"),
            connector("k1", "x"),
            connector("k2", "x"),
        ],
        vec![edge("a", "k1"), edge("k1", "k2"), edge("k2", "k1")],
        vec![],
    );
    assert_eq!(decision_links(&dead), BTreeSet::new());
    assert!(
        !is_expandable(&dead, "a"),
        "no decision or ghost neighbour to reveal"
    );
}

#[test]
fn expansion_self_link_is_not_a_decision_link_or_expansion() {
    // a is its own premise and conclusion through k.
    let m = model(
        vec![decision("a", "text"), connector("k", "x")],
        vec![edge("a", "k"), edge("k", "a")],
        vec![],
    );
    assert_eq!(
        decision_links(&m),
        BTreeSet::new(),
        "self-links are excluded"
    );
    assert_eq!(root_decisions(&m), set(&["a"]));
    assert!(!is_expandable(&m, "a"));
    assert_eq!(
        visible_nodes(&m, &ExpansionState::new(), false),
        set(&["a"])
    );
}

// ---- roots / seeds ----

#[test]
fn expansion_default_view_is_top_level_decisions_only() {
    let m = chain_model();
    assert_eq!(root_decisions(&m), set(&["a", "d"]));
    let state = ExpansionState::new();
    assert_eq!(visible_decisions(&m, &state), set(&["a", "d"]));
    assert_eq!(
        visible_nodes(&m, &state, false),
        set(&["a", "d"]),
        "connectors on links to hidden decisions stay hidden by default"
    );
    assert_eq!(visible_nodes(&m, &state, true), set(&["a", "d"]));
}

#[test]
fn expansion_pure_cycle_components_get_lowest_id_seed() {
    // a<->b pure cycle; c->d ordinary chain in another component; e isolated.
    let m = model(
        vec![
            decision("a", "text"),
            decision("b", "text"),
            decision("c", "text"),
            decision("d", "text"),
            decision("e", "text"),
            connector("k1", "x"),
            connector("k2", "x"),
            connector("k3", "x"),
        ],
        vec![
            edge("a", "k1"),
            edge("k1", "b"),
            edge("b", "k2"),
            edge("k2", "a"),
            edge("c", "k3"),
            edge("k3", "d"),
        ],
        vec![],
    );
    assert_eq!(
        root_decisions(&m),
        set(&["a", "c", "e"]),
        "seed is the lowest id of the rootless cycle component"
    );
    assert_eq!(
        visible_decisions(&m, &ExpansionState::new()),
        set(&["a", "c", "e"])
    );
    let state = expanded(&m, &["a"]);
    assert_eq!(visible_decisions(&m, &state), set(&["a", "b", "c", "e"]));
}

#[test]
fn expansion_cycle_with_root_downstream_gets_no_extra_seed() {
    // a -> b <-> c : component already has in-degree-0 root a.
    let m = model(
        vec![
            decision("a", "text"),
            decision("b", "text"),
            decision("c", "text"),
            connector("k1", "x"),
            connector("k2", "x"),
            connector("k3", "x"),
        ],
        vec![
            edge("a", "k1"),
            edge("k1", "b"),
            edge("b", "k2"),
            edge("k2", "c"),
            edge("c", "k3"),
            edge("k3", "b"),
        ],
        vec![],
    );
    assert_eq!(root_decisions(&m), set(&["a"]));
    assert_eq!(
        visible_decisions(&m, &expanded(&m, &["a"])),
        set(&["a", "b"])
    );
    assert_eq!(
        visible_decisions(&m, &expanded(&m, &["a", "b"])),
        set(&["a", "b", "c"])
    );
}

// ---- expansion / collapse semantics ----

#[test]
fn expansion_reveals_direct_neighbours_recursively() {
    let m = chain_model();
    assert_eq!(
        visible_decisions(&m, &expanded(&m, &["a"])),
        set(&["a", "b", "d"]),
        "expanding a reveals only its direct neighbour b, not c"
    );
    assert_eq!(
        visible_decisions(&m, &expanded(&m, &["a", "b"])),
        set(&["a", "b", "c", "d"])
    );
}

#[test]
fn expansion_reveals_premises_as_well_as_conclusions() {
    // r -> v and q -> p -> v. Roots r,q. Expanding r reveals v (conclusion
    // direction); expanding v then reveals p (premise direction).
    let m = model(
        vec![
            decision("r", "text"),
            decision("v", "text"),
            decision("q", "text"),
            decision("p", "text"),
            connector("k1", "x"),
            connector("k2", "x"),
            connector("k3", "x"),
        ],
        vec![
            edge("r", "k1"),
            edge("k1", "v"),
            edge("q", "k2"),
            edge("k2", "p"),
            edge("p", "k3"),
            edge("k3", "v"),
        ],
        vec![],
    );
    assert_eq!(
        visible_decisions(&m, &ExpansionState::new()),
        set(&["q", "r"])
    );
    assert_eq!(
        visible_decisions(&m, &expanded(&m, &["r"])),
        set(&["q", "r", "v"])
    );
    assert_eq!(
        visible_decisions(&m, &expanded(&m, &["r", "v"])),
        set(&["p", "q", "r", "v"]),
        "expanding v reveals its premise p"
    );
}

#[test]
fn expansion_collapse_keeps_card_and_shared_neighbour_via_other_parent() {
    // a,b co-premises of c (see co-premise fixture).
    let m = model(
        vec![
            decision("a", "text"),
            decision("b", "text"),
            decision("c", "text"),
            connector("k", "non-contradiction"),
        ],
        vec![edge("a", "k"), edge("b", "k"), edge("k", "c")],
        vec![],
    );
    let mut state = expanded(&m, &["a", "b"]);
    assert_eq!(visible_decisions(&m, &state), set(&["a", "b", "c"]));
    assert!(state.collapse("a"));
    assert!(!state.is_expanded("a"));
    assert_eq!(
        visible_decisions(&m, &state),
        set(&["a", "b", "c"]),
        "collapsed a stays visible (root) and c stays via expanded b"
    );
    assert!(state.collapse("b"));
    assert_eq!(
        visible_decisions(&m, &state),
        set(&["a", "b"]),
        "with both parents collapsed the shared neighbour c hides"
    );
}

#[test]
fn expansion_hidden_descendant_state_is_retained_and_restored() {
    let m = chain_model();
    let mut state = expanded(&m, &["a", "b"]);
    assert_eq!(visible_decisions(&m, &state), set(&["a", "b", "c", "d"]));
    assert!(state.collapse("a"));
    assert_eq!(
        visible_decisions(&m, &state),
        set(&["a", "d"]),
        "collapsing a hides b and c even though b's flag is retained"
    );
    assert!(
        state.is_expanded("b"),
        "descendant expansion retained while hidden"
    );
    assert!(state.expand(&m, "a"));
    assert_eq!(
        visible_decisions(&m, &state),
        set(&["a", "b", "c", "d"]),
        "re-expanding a restores b's expansion (c returns)"
    );
}

#[test]
fn expansion_cycles_terminate_when_expanding_around() {
    let m = model(
        vec![
            decision("a", "text"),
            decision("b", "text"),
            connector("k1", "x"),
            connector("k2", "x"),
        ],
        vec![
            edge("a", "k1"),
            edge("k1", "b"),
            edge("b", "k2"),
            edge("k2", "a"),
        ],
        vec![],
    );
    let state = expanded(&m, &["a", "b"]);
    assert_eq!(visible_decisions(&m, &state), set(&["a", "b"]));
    assert_eq!(
        visible_nodes(&m, &state, false),
        set(&["a", "b", "k1", "k2"])
    );
}

#[test]
fn expansion_toggle_and_expand_reject_connectors_ghosts_unknown_and_leaves() {
    let m = model(
        vec![
            decision("a", "text"),
            decision("b", "text"),
            decision("leaf", "text"),
            connector("k", "x"),
        ],
        vec![edge("a", "k"), edge("k", "b"), edge("k", "g")],
        vec![ghost("g")],
    );
    let mut state = ExpansionState::new();
    for id in ["k", "g", "missing", "leaf"] {
        assert!(!is_expandable(&m, id), "{id} must not be expandable");
        assert!(!state.toggle(&m, id), "toggle({id}) must be a no-op");
        assert!(!state.expand(&m, id), "expand({id}) must be a no-op");
        assert!(!state.is_expanded(id));
    }
    assert!(state.expanded().is_empty());
    // A real expandable decision flips both ways.
    assert!(state.toggle(&m, "a"));
    assert!(state.is_expanded("a"));
    assert!(state.toggle(&m, "a"));
    assert!(!state.is_expanded("a"));
}

#[test]
fn expansion_expand_all_and_collapse_all() {
    let m = chain_model();
    let mut state = ExpansionState::new();
    state.expand_all(&m);
    assert_eq!(
        state.expanded(),
        &set(&["a", "b", "c"]),
        "expand all sets every expandable decision (not leaf d, not connectors)"
    );
    assert_eq!(visible_decisions(&m, &state), set(&["a", "b", "c", "d"]));
    state.collapse_all();
    assert!(state.expanded().is_empty());
    assert_eq!(visible_decisions(&m, &state), set(&["a", "d"]));
}

#[test]
fn expansion_prune_drops_disappeared_and_rekindled_ids_keeps_survivors() {
    let m1 = chain_model();
    let mut state = expanded(&m1, &["a", "b"]);
    state.prune(&m1);
    assert_eq!(
        state.expanded(),
        &set(&["a", "b"]),
        "surviving decisions keep flags"
    );

    // b disappears; a survives but is now a leaf; add a stale flag by hand via
    // a second model where "b" is a connector: neither keeps a flag except a's
    // (a survives as a decision, per "pruned when ids disappear").
    let m2 = model(
        vec![decision("a", "text"), connector("b", "x")],
        vec![],
        vec![],
    );
    state.prune(&m2);
    assert_eq!(
        state.expanded(),
        &set(&["a"]),
        "disappeared/re-kindled ids are pruned across a reload"
    );
}

// ---- ghosts as leaves ----

#[test]
fn expansion_ghost_is_a_leaf_neighbour_not_expandable() {
    // a -> k -> g (missing conclusion). a's only neighbour is the ghost leaf.
    let m = model(
        vec![decision("a", "text"), connector("k", "x")],
        vec![edge("a", "k"), edge("k", "g")],
        vec![ghost("g")],
    );
    assert_eq!(decision_links(&m), BTreeSet::new());
    assert_eq!(ghost_neighbours(&m, "a"), set(&["g"]));
    assert!(
        is_expandable(&m, "a"),
        "a can expand to reveal its ghost leaf"
    );
    assert!(
        !is_expandable(&m, "g"),
        "ghosts are leaves, never expandable"
    );

    let state = ExpansionState::new();
    assert_eq!(
        visible_nodes(&m, &state, false),
        set(&["a"]),
        "ghost hidden until expanded"
    );
    let state = expanded(&m, &["a"]);
    assert_eq!(
        visible_decisions(&m, &state),
        set(&["a"]),
        "ghost is not a visible decision"
    );
    assert_eq!(
        visible_nodes(&m, &state, false),
        set(&["a", "g", "k"]),
        "expanding reveals the connector and the ghost leaf"
    );
    assert_eq!(
        visible_nodes(&m, &state, true),
        set(&["a", "g"]),
        "with connectors hidden the ghost leaf still shows, condensed"
    );
}

#[test]
fn expansion_ghost_premise_is_revealed_by_expanding_its_conclusion() {
    // g -> k -> a : ghost premise leaf behind root a.
    let m = model(
        vec![decision("a", "text"), connector("k", "x")],
        vec![edge("g", "k"), edge("k", "a")],
        vec![ghost("g")],
    );
    assert_eq!(root_decisions(&m), set(&["a"]));
    assert_eq!(ghost_neighbours(&m, "a"), set(&["g"]));
    let state = expanded(&m, &["a"]);
    assert_eq!(visible_nodes(&m, &state, false), set(&["a", "g", "k"]));
}

// ---- connector visibility / hide_connectors interplay ----

#[test]
fn expansion_connectors_appear_only_between_visible_decisions() {
    let m = chain_model();
    let state = expanded(&m, &["a"]);
    assert_eq!(
        visible_nodes(&m, &state, false),
        set(&["a", "b", "d", "k1"]),
        "k2 joins b-c but c is hidden, so k2 stays hidden"
    );
    assert_eq!(
        visible_nodes(&m, &state, true),
        set(&["a", "b", "d"]),
        "hide_connectors never shows connector cards"
    );
    let both = expanded(&m, &["a", "b"]);
    assert_eq!(
        visible_nodes(&m, &both, false),
        set(&["a", "b", "c", "d", "k1", "k2"])
    );
}

#[test]
fn expansion_effective_visible_nodes_respect_expansion_in_diff_mode() {
    // UPDATED expectation (expansion regression): diff mode must NOT force
    // the full graph visible; it respects the current expansion state.
    // (Previously asserted the full graph in diff — that behavior is the
    // reported bug being fixed.)
    let m = chain_model();
    let state = ExpansionState::new();
    assert_eq!(
        effective_visible_nodes(&m, &state, false, true),
        set(&["a", "d"]),
        "diff with nothing expanded shows only roots, like non-diff"
    );
    assert_eq!(
        effective_visible_nodes(&m, &state, true, true),
        set(&["a", "d"]),
        "diff + hide_connectors: still only the visible roots"
    );
    assert_eq!(
        effective_visible_nodes(&m, &state, false, false),
        visible_nodes(&m, &state, false)
    );
    let partial = expanded(&m, &["a"]);
    assert_eq!(
        effective_visible_nodes(&m, &partial, false, true),
        visible_nodes(&m, &partial, false),
        "diff keeps a partial expansion partial"
    );
}

// ---- search reveal ----

#[test]
fn expansion_search_reveal_expands_path_from_root_without_mutating_original() {
    // a->b->c->d chain, collapsed.
    let m = model(
        vec![
            decision("a", "text"),
            decision("b", "text"),
            decision("c", "text"),
            decision("d", "text"),
            connector("k1", "x"),
            connector("k2", "x"),
            connector("k3", "x"),
        ],
        vec![
            edge("a", "k1"),
            edge("k1", "b"),
            edge("b", "k2"),
            edge("k2", "c"),
            edge("c", "k3"),
            edge("k3", "d"),
        ],
        vec![],
    );
    let original = ExpansionState::new();
    let revealed = reveal_for_search(&m, &original, &set(&["c"]));
    assert!(
        original.expanded().is_empty(),
        "helper must not mutate the stored state"
    );
    assert_eq!(revealed.expanded(), &set(&["a", "b"]));
    assert!(
        visible_decisions(&m, &revealed).contains("c"),
        "hidden match c becomes visible while searching"
    );
    assert!(
        !visible_decisions(&m, &revealed).contains("d"),
        "reveal stops at the match; d stays hidden"
    );

    // Root and already-visible targets need nothing new.
    assert_eq!(
        reveal_for_search(&m, &original, &set(&["a"])).expanded(),
        &set(&[])
    );
    let partly = expanded(&m, &["a"]);
    assert_eq!(
        reveal_for_search(&m, &partly, &set(&["b"])).expanded(),
        &set(&["a"]),
        "b is already visible through expanded a"
    );
    assert_eq!(
        reveal_for_search(&m, &partly, &set(&["c"])).expanded(),
        &set(&["a", "b"]),
        "existing expansion is preserved and extended, not replaced"
    );
}

#[test]
fn expansion_search_reveal_is_deterministic_and_handles_cycles_and_multiple_targets() {
    // Diamond r->x, r->y, x->t, y->t. Sorted BFS picks x (lowest) path.
    let m = model(
        vec![
            decision("r", "text"),
            decision("x", "text"),
            decision("y", "text"),
            decision("t", "text"),
            connector("k1", "x"),
            connector("k2", "x"),
            connector("k3", "x"),
            connector("k4", "x"),
        ],
        vec![
            edge("r", "k1"),
            edge("k1", "x"),
            edge("r", "k2"),
            edge("k2", "y"),
            edge("x", "k3"),
            edge("k3", "t"),
            edge("y", "k4"),
            edge("k4", "t"),
        ],
        vec![],
    );
    let revealed = reveal_for_search(&m, &ExpansionState::new(), &set(&["t"]));
    assert_eq!(
        revealed.expanded(),
        &set(&["r", "x"]),
        "deterministic lowest-neighbour path"
    );
    assert!(visible_decisions(&m, &revealed).contains("t"));

    // Pure-cycle seed reaches the other cycle member.
    let cyc = model(
        vec![
            decision("a", "text"),
            decision("b", "text"),
            connector("k1", "x"),
            connector("k2", "x"),
        ],
        vec![
            edge("a", "k1"),
            edge("k1", "b"),
            edge("b", "k2"),
            edge("k2", "a"),
        ],
        vec![],
    );
    let revealed = reveal_for_search(&cyc, &ExpansionState::new(), &set(&["b"]));
    assert_eq!(revealed.expanded(), &set(&["a"]));
    assert_eq!(visible_decisions(&cyc, &revealed), set(&["a", "b"]));

    // Multiple targets across components union their paths.
    let both = reveal_for_search(&m, &ExpansionState::new(), &set(&["t", "y"]));
    assert!(
        !both.is_expanded("y"),
        "y is a target, its own flag is not needed"
    );
    assert!(visible_decisions(&m, &both).contains("t"));
    assert!(visible_decisions(&m, &both).contains("y"));
}

#[test]
fn expansion_search_reveal_handles_connector_and_ghost_targets() {
    let m = chain_model();
    // Connector k1 sits on a->b; revealing it expands a (b becomes visible,
    // so the connector between two visible decisions appears).
    let revealed = reveal_for_search(&m, &ExpansionState::new(), &set(&["k1"]));
    assert!(revealed.is_expanded("a"));
    assert!(
        visible_nodes(&m, &revealed, false).contains("k1"),
        "connector match becomes visible"
    );

    let gm = model(
        vec![decision("a", "text"), connector("k", "x")],
        vec![edge("a", "k"), edge("k", "g")],
        vec![ghost("g")],
    );
    let revealed = reveal_for_search(&gm, &ExpansionState::new(), &set(&["g"]));
    assert_eq!(revealed.expanded(), &set(&["a"]));
    assert_eq!(visible_nodes(&gm, &revealed, false), set(&["a", "g", "k"]));

    // Unknown targets change nothing.
    let revealed = reveal_for_search(&gm, &ExpansionState::new(), &set(&["nope"]));
    assert!(revealed.expanded().is_empty());
}

// ---- layout honours the visible set (all three layouts) ----

fn card_ids(layout: &crate::layout::Layout) -> BTreeSet<String> {
    layout.cards.iter().map(|card| card.id.clone()).collect()
}

fn edge_pairs(layout: &crate::layout::Layout) -> BTreeSet<(String, String)> {
    layout
        .edges
        .iter()
        .map(|edge| (edge.from.clone(), edge.to.clone()))
        .collect()
}

fn assert_edges_inside_cards(layout: &crate::layout::Layout) {
    let cards = card_ids(layout);
    for edge in &layout.edges {
        assert!(
            cards.contains(&edge.from) && cards.contains(&edge.to),
            "edge {} -> {} has a hidden endpoint; cards: {cards:?}",
            edge.from,
            edge.to
        );
    }
}

#[test]
fn expansion_flow_layout_draws_exactly_the_visible_graph() {
    let m = chain_model();
    let empty = ExpansionState::new();
    let visible = visible_nodes(&m, &empty, false);
    let layout = layout_visible_with(&m, &BTreeMap::new(), false, &visible);
    assert_eq!(card_ids(&layout), set(&["a", "d"]));
    assert!(
        layout.edges.is_empty(),
        "no edges to hidden endpoints: {:?}",
        layout.edges
    );
    assert!(layout.lanes.is_empty());

    let state = expanded(&m, &["a"]);
    let visible = visible_nodes(&m, &state, false);
    let layout = layout_visible_with(&m, &BTreeMap::new(), false, &visible);
    assert_eq!(card_ids(&layout), set(&["a", "b", "d", "k1"]));
    assert_eq!(edge_pairs(&layout), pairs(&[("a", "k1"), ("k1", "b")]));
    assert_edges_inside_cards(&layout);

    // Condense under hide_connectors: one a->b arrow, no connector card.
    let visible = visible_nodes(&m, &state, true);
    let layout = layout_visible_with(&m, &BTreeMap::new(), true, &visible);
    assert_eq!(card_ids(&layout), set(&["a", "b", "d"]));
    assert_eq!(edge_pairs(&layout), pairs(&[("a", "b")]));
    assert_edges_inside_cards(&layout);
}

#[test]
fn expansion_flow_layout_condensed_flags_survive_and_no_phantom_ranks() {
    // Stale hop a->k must OR into the condensed a->b edge.
    let m = model(
        vec![
            decision("a", "text"),
            decision("b", "text"),
            connector("k", "x"),
        ],
        vec![edge_flags("a", "k", true), edge("k", "b")],
        vec![],
    );
    let state = expanded(&m, &["a"]);
    let visible = visible_nodes(&m, &state, true);
    let layout = layout_visible_with(&m, &BTreeMap::new(), true, &visible);
    assert_eq!(layout.edges.len(), 1);
    assert!(
        layout.edges[0].flags.stale,
        "condensed edge keeps hop flags: {:?}",
        layout.edges[0]
    );

    // Arbitrary visible subset {a, c} of a->b->c: b creates no phantom rank.
    let chain = model(
        vec![
            decision("a", "text"),
            decision("b", "text"),
            decision("c", "text"),
        ],
        vec![edge("a", "b"), edge("b", "c")],
        vec![],
    );
    let layout = layout_visible_with(&chain, &BTreeMap::new(), false, &set(&["a", "c"]));
    assert_eq!(card_ids(&layout), set(&["a", "c"]));
    for card in &layout.cards {
        assert_eq!(
            card.rank, 0,
            "hidden b must not leave a phantom rank gap: {:?}",
            layout.cards
        );
    }
    assert!(layout.edges.is_empty());
}

#[test]
fn expansion_flow_layout_preserves_manual_positions_by_id() {
    let m = chain_model();
    let state = expanded(&m, &["a"]);
    let visible = visible_nodes(&m, &state, false);
    let mut positions = BTreeMap::new();
    positions.insert("a".to_string(), (100., 200.));
    positions.insert("c".to_string(), (999., 999.)); // hidden: ignored, no panic
    let layout = layout_visible_with(&m, &positions, false, &visible);
    let a = layout
        .cards
        .iter()
        .find(|card| card.id == "a")
        .expect("a card");
    assert_eq!(
        (a.rect.x + a.rect.w * 0.5, a.rect.y + a.rect.h * 0.5),
        (100., 200.),
        "manual centre for a surviving id is preserved"
    );
    assert!(!card_ids(&layout).contains("c"));
}

#[test]
fn expansion_grouped_lanes_have_no_hidden_types_or_members() {
    // r(beta) -> k -> h(alpha); s(beta) isolated root.
    let m = model(
        vec![
            decision("r", "beta"),
            decision("s", "beta"),
            decision("h", "alpha"),
            connector("k", "non-contradiction"),
        ],
        vec![edge("r", "k"), edge("k", "h")],
        vec![],
    );
    let visible = visible_nodes(&m, &ExpansionState::new(), false);
    let layout = layout_by_type_with_visible(&m, false, &visible);
    assert_eq!(card_ids(&layout), set(&["r", "s"]));
    let lane_keys: Vec<Option<String>> = layout
        .lanes
        .iter()
        .map(|lane| lane.kind_type.clone())
        .collect();
    assert_eq!(
        lane_keys,
        vec![Some("beta".to_string())],
        "no phantom alpha lane for the hidden decision"
    );
    assert_eq!(
        layout.lanes[0].members,
        vec!["r".to_string(), "s".to_string()]
    );
    assert_edges_inside_cards(&layout);

    let state = expanded(&m, &["r"]);
    let visible = visible_nodes(&m, &state, false);
    let layout = layout_by_type_with_visible(&m, false, &visible);
    assert_eq!(card_ids(&layout), set(&["h", "k", "r", "s"]));
    let mut keys: Vec<String> = layout
        .lanes
        .iter()
        .filter_map(|lane| lane.kind_type.clone())
        .collect();
    keys.sort();
    assert_eq!(keys, vec!["alpha", "beta", "non-contradiction"]);
    for lane in &layout.lanes {
        assert!(
            !lane.members.is_empty(),
            "lane {:?} must not be empty",
            lane.kind_type
        );
        for member in &lane.members {
            assert!(
                visible.contains(member),
                "lane member {member} must be visible"
            );
        }
    }
    assert_edges_inside_cards(&layout);
}

#[test]
fn expansion_grouped_clusters_have_no_hidden_types_or_members() {
    let m = model(
        vec![
            decision("r", "beta"),
            decision("s", "beta"),
            decision("h", "alpha"),
            connector("k", "non-contradiction"),
        ],
        vec![edge("r", "k"), edge("k", "h")],
        vec![],
    );
    let visible = visible_nodes(&m, &ExpansionState::new(), false);
    let layout = layout_by_type_clusters_with_visible(&m, false, &visible);
    assert_eq!(card_ids(&layout), set(&["r", "s"]));
    let lane_keys: Vec<Option<String>> = layout
        .lanes
        .iter()
        .map(|lane| lane.kind_type.clone())
        .collect();
    assert_eq!(
        lane_keys,
        vec![Some("beta".to_string())],
        "no phantom alpha cluster"
    );

    let state = expanded(&m, &["r"]);
    let visible = visible_nodes(&m, &state, false);
    let layout = layout_by_type_clusters_with_visible(&m, false, &visible);
    assert_eq!(card_ids(&layout), set(&["h", "k", "r", "s"]));
    assert_edges_inside_cards(&layout);
}

// ---- view / graph-pane wiring (source-structure style, as elsewhere) ----

fn source(file: &str) -> String {
    fs::read_to_string(format!("{}/src/{file}", env!("CARGO_MANIFEST_DIR")))
        .unwrap_or_else(|error| panic!("read src/{file}: {error}"))
}

/// Slice from `marker` to the next method/function boundary at the same-ish
/// indentation, or `chars` bytes when `marker` is a call site.
fn section<'a>(src: &'a str, marker: &str) -> &'a str {
    let start = src
        .find(marker)
        .unwrap_or_else(|| panic!("source must contain {marker:?}"));
    let rest = &src[start..];
    let mut end = rest.len();
    for boundary in [
        "\n    pub(crate) fn ",
        "\n    pub fn ",
        "\n    fn ",
        "\npub(crate) fn ",
        "\npub fn ",
        "\nfn ",
    ] {
        if let Some(at) = rest[1..].find(boundary) {
            end = end.min(at + 1);
        }
    }
    &rest[..end]
}

#[test]
fn wiring_view_holds_session_expansion_state_and_actions() {
    let view = source("view.rs");
    assert!(
        view.contains("expansion: crate::expansion::ExpansionState"),
        "AppView must hold session-only expansion state (not in settings)"
    );
    assert!(
        view.contains("pre_search_expansion: Option<crate::expansion::ExpansionState>"),
        "AppView must stash the pre-search expansion so clearing search restores it"
    );
    for method in ["fn toggle_expansion(", "fn expand_all(", "fn collapse_all("] {
        assert!(view.contains(method), "AppView must provide {method}");
    }
    // Scope to production code: the settings test module legitimately mentions
    // "shell expansion" in an unrelated comment.
    let settings = source("settings.rs");
    let settings_production = settings.split("#[cfg(test)]").next().expect("production settings");
    assert!(
        !settings_production.contains("expansion"),
        "expansion state is session-only and must not be persisted to settings"
    );
}

#[test]
fn wiring_toggle_expansion_reconciles_selection_and_preserves_anchor() {
    let view = source("view.rs");
    let toggle = section(&view, "fn toggle_expansion(");
    assert!(
        toggle.contains("diff.is_some()"),
        "expansion controls are disabled in diff mode: {toggle:?}"
    );
    assert!(
        toggle.contains("rebuild_layout("),
        "toggle must rebuild: {toggle:?}"
    );
    assert!(
        toggle.contains("visible_order") && toggle.contains("selection.retain"),
        "collapsing away a selected node reconciles selection like hide_connectors: {toggle:?}"
    );
    assert!(
        !toggle.contains("fit_pending = true"),
        "expansion/collapse must preserve the toggled card position, not refit: {toggle:?}"
    );
    assert!(
        toggle.contains("pan_by"),
        "toggle must re-anchor the viewport on the toggled card: {toggle:?}"
    );
}

#[test]
fn wiring_rebuild_layout_and_visible_order_use_effective_visible_set() {
    let view = source("view.rs");
    let rebuild = section(&view, "fn rebuild_layout(");
    assert!(
        rebuild.contains("effective_visible_nodes"),
        "rebuild_layout must drive every layout from the effective visible set: {rebuild:?}"
    );
    for call in [
        "layout_visible_with(",
        "layout_by_type(",
        "layout_by_type_clusters(",
    ] {
        assert!(
            rebuild.contains(call),
            "rebuild_layout must call {call}: {rebuild:?}"
        );
    }
    assert!(
        rebuild.contains("self.positions"),
        "flow branch keeps manual positions: {rebuild:?}"
    );

    let order = section(&view, "fn visible_order(");
    assert!(
        order.contains("effective_visible_nodes"),
        "visible_order (j/k, shift-range, marquee, agent, menus) must see only visible nodes: {order:?}"
    );

    let apply = section(&view, "fn apply_load(");
    assert!(
        apply.contains("expansion.prune("),
        "reload must prune expansion flags for ids that disappeared: {apply:?}"
    );
}

#[test]
fn wiring_search_reveal_and_restore_hooks_exist() {
    let view = source("view.rs");
    assert!(
        view.contains("reveal_for_search"),
        "search must temporarily reveal hidden matches via the pure helper"
    );
    let close = section(&view, "fn close_search(");
    assert!(
        close.contains("pre_search_expansion.take()"),
        "clearing search must restore the pre-search expansion: {close:?}"
    );
}

#[test]
fn wiring_card_affordance_and_context_menu() {
    let graph = source("graph_pane.rs");
    let pane = section(&graph, "fn render_pane(");
    assert!(
        pane.contains("expand-toggle:"),
        "cards need a stable expand/collapse affordance element: {{}}"
    );
    assert!(
        pane.contains("is_expandable"),
        "affordance only on expandable decisions"
    );
    assert!(
        pane.contains("\"+\"") && pane.contains("\"-\""),
        "affordance glyphs are + / - (no hidden-neighbour count)"
    );
    let toggle_at = pane
        .find("expand-toggle:")
        .expect("expand affordance in render_pane");
    let window = &pane[toggle_at..(toggle_at + 600).min(pane.len())];
    assert!(
        window.contains("toggle_expansion") && window.contains("stop_propagation"),
        "+/- click toggles expansion without selecting/dragging: {window:?}"
    );
    assert!(
        !window.contains(".select("),
        "+/- click must not select the card: {window:?}"
    );
    let menu_at = pane.find(".context_menu(").expect("card context menu");
    let menu = &pane[menu_at..];
    assert!(
        menu.contains("\"expand\"") && menu.contains("\"collapse\""),
        "context menu carries expand/collapse items: {{}}"
    );
    assert!(
        menu.contains("toggle_expansion"),
        "menu items call toggle_expansion"
    );
}

#[test]
fn wiring_expand_all_collapse_all_actions_in_panels() {
    let panels = source("panels.rs");
    assert!(
        panels.contains("\"expand all\""),
        "panels must offer expand all"
    );
    assert!(
        panels.contains("\"collapse all\""),
        "panels must offer collapse all"
    );
    assert!(
        panels.contains("expand_all("),
        "expand all action must call the view method"
    );
    assert!(
        panels.contains("collapse_all("),
        "collapse all action must call the view method"
    );
}
