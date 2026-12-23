//! RED contract tests for the pure history/version domain core (`crate::history`).
//!
//! Nothing here touches the UI toolkit, the filesystem or a VCS process: the module under
//! test is pure Rust over `std` collections. `src/history.rs` does not exist
//! yet, so this file is expected to fail to compile until the implementer
//! creates it with the API below.
//!
//! # Intended API (all pure, `std` only)
//!
//! ```text
//! // ---- revisions and timelines -------------------------------------------
//! #[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
//! pub enum RevisionId { Commit(String), WorkingTree }
//! impl RevisionId {
//!     pub fn commit(id: &str) -> Self;
//!     pub fn is_working_tree(&self) -> bool;
//! }
//!
//! pub struct HistoryDag; // a described revision DAG, parents ordered first-parent first
//! impl HistoryDag {
//!     pub fn new() -> Self;
//!     pub fn insert(&mut self, id: &str, parents: &[&str]);
//!     pub fn parents(&self, id: &str) -> Option<&[String]>;
//!     /// head first, then parents[0] repeatedly, down to a root; never invents a
//!     /// place for a non-first parent.
//!     pub fn first_parent_path(&self, head: &str) -> Vec<String>;
//!     /// Same, but a revision in `choices` follows that parent index instead.
//!     pub fn ancestry_path(&self, head: &str, choices: &BTreeMap<String, usize>) -> Vec<String>;
//!     /// Revisions reachable from `tip`, minus `base` and its ancestors,
//!     /// parents before children, ties by id.
//!     pub fn range_revisions(&self, base: &str, tip: &str) -> Vec<String>;
//! }
//!
//! // ---- cursors per selected branch ----------------------------------------
//! pub struct BranchCursor;
//! impl BranchCursor {
//!     pub fn at_working_tree(branch: &str, head: &str) -> Self; // focus = WorkingTree
//!     pub fn branch(&self) -> &str;
//!     pub fn head(&self) -> &str;
//!     pub fn focus(&self) -> &RevisionId;
//!     pub fn anchor(&self) -> Option<&RevisionId>;
//!     pub fn is_working_tree(&self) -> bool;
//!     pub fn focus_commit(&mut self, id: &str);
//!     pub fn focus_working_tree(&mut self);
//!     pub fn set_anchor(&mut self, id: RevisionId);
//!     pub fn clear_anchor(&mut self);
//!     pub fn range(&self) -> Option<(RevisionId, RevisionId)>; // (anchor, focus)
//! }
//!
//! pub struct HistorySelection;
//! impl HistorySelection {
//!     pub fn new() -> Self;
//!     pub fn select(&mut self, branch: &str, head: &str) -> bool; // first is primary
//!     pub fn deselect(&mut self, branch: &str) -> bool; // primary promotes next
//!     pub fn is_selected(&self, branch: &str) -> bool;
//!     pub fn set_primary(&mut self, branch: &str) -> bool;
//!     pub fn primary(&self) -> Option<&str>;
//!     pub fn cursor(&self, branch: &str) -> Option<&BranchCursor>;
//!     pub fn cursor_mut(&mut self, branch: &str) -> Option<&mut BranchCursor>;
//!     pub fn topology_head(&self) -> Option<&str>; // primary branch's head
//!     pub fn secondary(&self) -> Vec<&str>; // selected, not primary, sorted
//!     pub fn focus(&self, branch: &str) -> Option<&RevisionId>;
//! }
//!
//! // ---- change layers and composed version state --------------------------
//! #[derive(Clone, Copy, Debug, PartialEq, Eq)]
//! pub enum ChangeKind { Added, Removed, Changed }
//!
//! #[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
//! pub struct EdgeKey { /* parent, child */ }
//! impl EdgeKey {
//!     pub fn new(parent: RevisionId, child: RevisionId) -> Self;
//!     pub fn parent(&self) -> &RevisionId;
//!     pub fn child(&self) -> &RevisionId;
//! }
//!
//! #[derive(Clone, Debug, PartialEq, Eq)]
//! pub struct NodeVersion { pub node: String, pub digest: String, pub path: String, pub origin: RevisionId }
//! impl NodeVersion { pub fn new(node: &str, digest: &str, path: &str, origin: RevisionId) -> Self; }
//!
//! #[derive(Clone, Debug, PartialEq, Eq)]
//! pub struct ChangeLayer; // one precomputed parent -> child change
//! impl ChangeLayer {
//!     pub fn new(edge: EdgeKey, origin: RevisionId) -> Self;
//!     pub fn record(&mut self, node: &str, kind: ChangeKind, digest: &str, path: &str) -> &mut Self;
//!     pub fn edge(&self) -> &EdgeKey;
//!     pub fn origin(&self) -> &RevisionId;
//!     pub fn fact(&self, node: &str) -> Option<ChangeKind>;
//!     pub fn version(&self, node: &str) -> Option<&NodeVersion>;
//!     pub fn versions(&self) -> impl Iterator<Item = &NodeVersion>;
//!     pub fn affected(&self) -> BTreeMap<String, String>; // node -> path
//!     pub fn provenance(&self) -> BTreeMap<RevisionId, BTreeSet<String>>; // change -> nodes
//! }
//!
//! #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
//! pub struct VersionSummary { pub nodes: usize, pub versions: usize, pub removed: usize }
//!
//! pub struct VersionStack;
//! impl VersionStack {
//!     pub fn node(&self) -> &str;
//!     pub fn len(&self) -> usize; // distinct content digests
//!     pub fn digests(&self) -> Vec<&str>; // encounter order
//!     pub fn versions(&self) -> &[NodeVersion];
//! }
//!
//! #[derive(Clone, Debug, Default)]
//! pub struct VersionState;
//! impl VersionState {
//!     pub fn new() -> Self;
//!     /// Union by node id; a later version replaces the earlier one and a
//!     /// repeated content digest never grows the stack.
//!     pub fn apply(&mut self, layer: &ChangeLayer);
//!     pub fn compose<'a>(layers: impl IntoIterator<Item = &'a ChangeLayer>) -> Self;
//!     pub fn latest(&self, node: &str) -> Option<&NodeVersion>;
//!     pub fn contains(&self, node: &str) -> bool;
//!     pub fn len(&self) -> usize; // present unique node ids
//!     pub fn is_empty(&self) -> bool;
//!     pub fn nodes(&self) -> impl Iterator<Item = &str>;
//!     pub fn stack(&self, node: &str) -> Option<&VersionStack>;
//!     pub fn stacks(&self) -> impl Iterator<Item = &VersionStack>;
//!     pub fn summary(&self) -> VersionSummary;
//! }
//!
//! // ---- range accumulation over the DAG -----------------------------------
//! pub struct LayerCache;
//! impl LayerCache {
//!     pub fn new() -> Self;
//!     pub fn insert(&mut self, layer: ChangeLayer);
//!     pub fn get(&self, edge: &EdgeKey) -> Option<&ChangeLayer>;
//!     pub fn len(&self) -> usize;
//! }
//! /// Compose every cached parent -> child layer in (base, tip], in DAG order.
//! pub fn compose_range(dag: &HistoryDag, cache: &LayerCache, base: &str, tip: &str) -> VersionState;
//!
//! // ---- progressive cache -------------------------------------------------
//! #[derive(Clone, Copy, Debug, PartialEq, Eq)]
//! pub enum Coverage { Provisional, Final }
//! #[derive(Clone, Copy, Debug, PartialEq, Eq)]
//! pub enum CacheStatus { Inserted, Upgraded, Replaced, Unchanged, Stale, Conflicting }
//! #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
//! pub struct RequestId;
//! #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
//! pub struct WorkingTreeKey;
//!
//! pub struct HistoryCache;
//! impl HistoryCache {
//!     pub fn new() -> Self;
//!     pub fn request(&mut self) -> RequestId; // newer requests supersede older ones
//!     pub fn is_current(&self, request: RequestId) -> bool;
//!     pub fn apply(&mut self, request: RequestId, layer: ChangeLayer, coverage: Coverage) -> CacheStatus;
//!     pub fn coverage(&self, edge: &EdgeKey) -> Option<Coverage>;
//!     pub fn layer(&self, edge: &EdgeKey) -> Option<&ChangeLayer>;
//!     pub fn missing(&self, edges: &[EdgeKey]) -> Vec<EdgeKey>;
//!     pub fn working_key(&self) -> WorkingTreeKey;
//!     pub fn bump_working(&mut self) -> WorkingTreeKey; // invalidates the old key
//!     pub fn set_working_tree(&mut self, key: WorkingTreeKey, layer: ChangeLayer) -> bool;
//!     pub fn working_tree(&self, key: WorkingTreeKey) -> Option<&ChangeLayer>;
//! }
//!
//! // ---- temporary reveal over base expansion state ------------------------
//! #[derive(Clone, Copy, Debug, PartialEq, Eq)]
//! pub struct RevealConfig { pub cap: usize }
//! impl RevealConfig { pub fn new(cap: usize) -> Self; }
//!
//! #[derive(Clone, Debug, PartialEq, Eq)]
//! pub struct RevealResult {
//!     pub expanded: BTreeSet<String>, // base union revealed
//!     pub revealed: BTreeSet<String>, // newly revealed only
//!     pub capped: bool,
//! }
//! /// For each changed revision (sorted), add its first-parent path upward.
//! /// `base` is never mutated; at most `config.cap` new nodes are added.
//! pub fn reveal_for_changes(
//!     dag: &HistoryDag,
//!     base: &BTreeSet<String>,
//!     changed: &BTreeSet<String>,
//!     config: RevealConfig,
//! ) -> RevealResult;
//! ```

use std::collections::{BTreeMap, BTreeSet};

use crate::history::{
    compose_range, reveal_for_changes, BranchCursor, CacheStatus, ChangeKind, ChangeLayer,
    Coverage, EdgeKey, HistoryCache, HistoryDag, HistorySelection, LayerCache, NodeVersion,
    RevealConfig, RevisionId, VersionState,
};

// ---- helpers ---------------------------------------------------------------

fn strings(items: &[&str]) -> Vec<String> {
    items.iter().map(|item| item.to_string()).collect()
}

fn set(items: &[&str]) -> BTreeSet<String> {
    items.iter().map(|item| item.to_string()).collect()
}

fn commit(id: &str) -> RevisionId {
    RevisionId::commit(id)
}

fn edge(parent: &str, child: &str) -> EdgeKey {
    EdgeKey::new(commit(parent), commit(child))
}

fn layer(parent: &str, child: &str, origin: &str) -> ChangeLayer {
    ChangeLayer::new(edge(parent, child), commit(origin))
}

/// `r` is the root; `b` and `c` are side branches from `a`; `m` merges them.
fn dag() -> HistoryDag {
    let mut dag = HistoryDag::new();
    dag.insert("r", &[]);
    dag.insert("a", &["r"]);
    dag.insert("b", &["a"]);
    dag.insert("c", &["a"]);
    dag.insert("m", &["b", "c"]);
    dag
}

// ---- 1. branch/head timelines ---------------------------------------------

#[test]
fn first_parent_path_follows_first_parent_and_ignores_side_branch() {
    let dag = dag();
    assert_eq!(
        dag.parents("m")
            .unwrap()
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        vec!["b", "c"]
    );

    let path = dag.first_parent_path("m");
    assert_eq!(path, strings(&["m", "b", "a", "r"]));
    // No invented linear position for the merged side branch.
    assert!(!path.contains(&"c".to_string()));
}

#[test]
fn ancestry_path_honours_explicit_merge_parent_choice() {
    let dag = dag();
    let mut choices = BTreeMap::new();
    choices.insert("m".to_string(), 1usize);
    assert_eq!(
        dag.ancestry_path("m", &choices),
        strings(&["m", "c", "a", "r"])
    );

    // A choice for a non-merge revision is harmless; first parent is the default.
    choices.insert("a".to_string(), 0);
    assert_eq!(dag.ancestry_path("b", &choices), strings(&["b", "a", "r"]));
}

#[test]
fn first_parent_path_terminates_at_root_or_missing_head() {
    let dag = dag();
    assert_eq!(dag.first_parent_path("r"), strings(&["r"]));
    assert_eq!(dag.first_parent_path("a"), strings(&["a", "r"]));
    assert!(dag.first_parent_path("missing").is_empty());
}

#[test]
fn range_revisions_excludes_base_and_its_ancestors_in_dag_order() {
    let dag = dag();
    assert_eq!(
        dag.range_revisions("r", "m"),
        strings(&["a", "b", "c", "m"])
    );
    assert_eq!(dag.range_revisions("a", "m"), strings(&["b", "c", "m"]));
    assert!(dag.range_revisions("m", "m").is_empty());
}

// ---- 2. cursor state per selected branch ----------------------------------

#[test]
fn branch_cursor_defaults_to_working_tree_and_returns_to_it() {
    let mut cursor = BranchCursor::at_working_tree("main", "m");
    assert_eq!(cursor.branch(), "main");
    assert_eq!(cursor.head(), "m");
    assert!(cursor.is_working_tree());
    assert_eq!(cursor.focus(), &RevisionId::WorkingTree);
    // The working-tree pseudo-change is distinct from every commit.
    assert_ne!(cursor.focus(), &commit("m"));

    cursor.focus_commit("b");
    assert!(!cursor.is_working_tree());
    assert_eq!(cursor.focus(), &commit("b"));

    cursor.focus_working_tree();
    assert!(cursor.is_working_tree());
    assert_eq!(cursor.focus(), &RevisionId::WorkingTree);
}

#[test]
fn anchor_forms_an_optional_range_from_anchor_to_focus() {
    let mut cursor = BranchCursor::at_working_tree("main", "m");
    assert_eq!(cursor.anchor(), None);
    assert_eq!(cursor.range(), None);

    cursor.focus_commit("b");
    cursor.set_anchor(commit("r"));
    assert_eq!(cursor.anchor(), Some(&commit("r")));
    assert_eq!(cursor.range(), Some((commit("r"), commit("b"))));

    cursor.clear_anchor();
    assert_eq!(cursor.range(), None);
}

#[test]
fn selection_keeps_primary_topology_and_secondary_cursors() {
    let mut selection = HistorySelection::new();
    assert_eq!(selection.primary(), None);

    assert!(selection.select("main", "m"));
    assert!(selection.select("feature", "c"));
    assert!(!selection.select("main", "m")); // already selected
    assert_eq!(selection.primary(), Some("main"));
    assert_eq!(selection.topology_head(), Some("m"));
    assert_eq!(selection.secondary(), vec!["feature"]);

    // Both cursors contribute their own focus; only the primary sets topology.
    assert_eq!(selection.focus("main"), Some(&RevisionId::WorkingTree));
    assert_eq!(selection.focus("feature"), Some(&RevisionId::WorkingTree));
    selection.cursor_mut("feature").unwrap().focus_commit("c");
    assert_eq!(selection.focus("feature"), Some(&commit("c")));
    assert_eq!(selection.focus("main"), Some(&RevisionId::WorkingTree));
    assert_eq!(selection.topology_head(), Some("m"));

    // Explicitly re-rooting topology does not move any cursor.
    assert!(selection.set_primary("feature"));
    assert_eq!(selection.primary(), Some("feature"));
    assert_eq!(selection.topology_head(), Some("c"));
    assert_eq!(selection.secondary(), vec!["main"]);
    assert_eq!(selection.focus("main"), Some(&RevisionId::WorkingTree));
}

#[test]
fn deselecting_primary_promotes_the_next_selected_branch() {
    let mut selection = HistorySelection::new();
    selection.select("main", "m");
    selection.select("feature", "c");

    assert!(selection.deselect("main"));
    assert!(!selection.is_selected("main"));
    assert_eq!(selection.primary(), Some("feature"));

    assert!(selection.deselect("feature"));
    assert_eq!(selection.primary(), None);
    assert!(!selection.deselect("feature"));
}

// ---- 3. change layer / version model --------------------------------------

#[test]
fn applying_layers_unions_by_node_and_replaces_with_later_version() {
    let mut first = layer("r", "a", "a");
    first.record("x", ChangeKind::Added, "d1", "src/x.rs");
    first.record("y", ChangeKind::Added, "dy", "src/y.rs");

    let mut second = layer("a", "b", "b");
    second.record("x", ChangeKind::Changed, "d2", "src/x.rs");

    let state = VersionState::compose([&first, &second]);

    assert_eq!(state.len(), 2); // x and y, never x twice
    assert_eq!(state.summary().nodes, 2);
    assert_eq!(state.latest("x").unwrap().digest, "d2");
    assert_eq!(state.latest("x").unwrap().origin, commit("b"));
    assert_eq!(state.latest("y").unwrap().digest, "dy");
}

#[test]
fn content_identical_versions_dedupe_by_digest_across_different_commits() {
    let mut first = layer("r", "a", "a");
    first.record("x", ChangeKind::Added, "same-digest", "src/x.rs");
    let mut second = layer("a", "b", "b");
    second.record("x", ChangeKind::Changed, "same-digest", "src/x.rs");

    let state = VersionState::compose([&first, &second]);
    let stack = state.stack("x").unwrap();
    assert_eq!(stack.len(), 1);
    assert_eq!(stack.digests(), vec!["same-digest"]);
    assert_eq!(state.summary().versions, 1);
}

#[test]
fn distinct_versions_produce_stack_entries_in_encounter_order() {
    let mut first = layer("r", "a", "a");
    first.record("x", ChangeKind::Added, "d1", "src/x.rs");
    let mut second = layer("a", "b", "b");
    second.record("x", ChangeKind::Changed, "d2", "src/x.rs");
    let mut third = layer("b", "m", "m");
    third.record("x", ChangeKind::Changed, "d3", "src/x.rs");

    let state = VersionState::compose([&first, &second, &third]);
    let stack = state.stack("x").unwrap();
    assert_eq!(stack.node(), "x");
    assert_eq!(stack.len(), 3);
    assert_eq!(stack.digests(), vec!["d1", "d2", "d3"]);
    assert_eq!(stack.versions().len(), 3);
    assert_eq!(state.latest("x").unwrap().digest, "d3");
}

#[test]
fn layer_provenance_maps_origin_change_to_affected_nodes_and_paths() {
    let mut change = layer("r", "a", "a");
    change.record("x", ChangeKind::Added, "dx", "src/x.rs");
    change.record("y", ChangeKind::Changed, "dy", "src/y.rs");

    assert_eq!(change.edge(), &edge("r", "a"));
    assert_eq!(change.origin(), &commit("a"));
    assert_eq!(change.fact("x"), Some(ChangeKind::Added));
    assert_eq!(change.fact("missing"), None);
    assert_eq!(change.version("x").unwrap().path, "src/x.rs");
    assert_eq!(change.versions().count(), 2);

    let affected = change.affected();
    assert_eq!(affected.get("x").map(String::as_str), Some("src/x.rs"));
    assert_eq!(affected.get("y").map(String::as_str), Some("src/y.rs"));

    let provenance = change.provenance();
    assert_eq!(provenance[&commit("a")], set(&["x", "y"]));
}

#[test]
fn removed_facts_tombstone_nodes_without_a_version() {
    let mut first = layer("r", "a", "a");
    first.record("x", ChangeKind::Added, "dx", "src/x.rs");
    first.record("y", ChangeKind::Added, "dy", "src/y.rs");

    let mut removal = layer("a", "b", "b");
    removal.record("x", ChangeKind::Removed, "", "src/x.rs");
    assert_eq!(removal.fact("x"), Some(ChangeKind::Removed));
    assert!(removal.version("x").is_none());

    let state = VersionState::compose([&first, &removal]);
    assert!(!state.contains("x"));
    assert!(state.latest("x").is_none());
    assert!(state.stack("x").is_none());
    assert_eq!(state.summary().nodes, 1); // y
    assert_eq!(state.summary().removed, 1); // tombstoned x
}

#[test]
fn node_version_constructor_keeps_identity_digest_path_and_origin() {
    let version = NodeVersion::new("x", "digest", "src/x.rs", commit("a"));
    assert_eq!(version.node, "x");
    assert_eq!(version.digest, "digest");
    assert_eq!(version.path, "src/x.rs");
    assert_eq!(version.origin, commit("a"));
}

// ---- 4. range accumulation on a merge DAG --------------------------------

#[test]
fn compose_range_across_merge_does_not_double_count_branch_changes() {
    let dag = dag();
    let mut cache = LayerCache::new();

    let mut root = layer("r", "a", "a");
    root.record("x", ChangeKind::Added, "dx", "src/x.rs");
    cache.insert(root);

    let mut main = layer("a", "b", "b");
    main.record("y", ChangeKind::Added, "dy", "src/y.rs");
    cache.insert(main);

    let mut feature = layer("a", "c", "c");
    feature.record("z", ChangeKind::Added, "dz", "src/z.rs");
    cache.insert(feature);

    // The merge already contains the feature's z and the mainline's y. Its two
    // parent layers each repeat one of them; version composition must not add
    // them a second time.
    let mut merge_from_main = layer("b", "m", "m");
    merge_from_main.record("z", ChangeKind::Added, "dz", "src/z.rs");
    merge_from_main.record("w", ChangeKind::Added, "dw", "src/w.rs");
    cache.insert(merge_from_main);

    let mut merge_from_feature = layer("c", "m", "m");
    merge_from_feature.record("y", ChangeKind::Added, "dy", "src/y.rs");
    merge_from_feature.record("w", ChangeKind::Added, "dw", "src/w.rs");
    cache.insert(merge_from_feature);

    let state = compose_range(&dag, &cache, "r", "m");

    assert_eq!(state.summary().nodes, 4); // x, y, z, w
    assert_eq!(state.summary().versions, 4); // one digest each
    assert_eq!(state.stack("y").unwrap().len(), 1);
    assert_eq!(state.stack("z").unwrap().len(), 1);
    assert_eq!(state.stack("w").unwrap().len(), 1);
    assert_eq!(state.latest("x").unwrap().origin, commit("a"));
}

#[test]
fn layer_cache_looks_up_precomputed_edges_by_key() {
    let mut cache = LayerCache::new();
    let a_to_b = layer("a", "b", "b");
    cache.insert(a_to_b.clone());

    assert_eq!(cache.len(), 1);
    assert_eq!(cache.get(&edge("a", "b")), Some(&a_to_b));
    assert_eq!(cache.get(&edge("r", "a")), None);
}

// ---- 5. progressive cache state ------------------------------------------

#[test]
fn stale_request_answers_are_rejected() {
    let mut cache = HistoryCache::new();
    let old = cache.request();
    let new = cache.request();
    assert!(!cache.is_current(old));
    assert!(cache.is_current(new));

    let answer = layer("r", "a", "a");
    assert_eq!(
        cache.apply(old, answer.clone(), Coverage::Final),
        CacheStatus::Stale
    );
    assert!(cache.layer(&edge("r", "a")).is_none());

    assert_eq!(
        cache.apply(new, answer, Coverage::Final),
        CacheStatus::Inserted
    );
    assert_eq!(cache.coverage(&edge("r", "a")), Some(Coverage::Final));
}

#[test]
fn cached_layers_mean_a_cursor_move_needs_no_new_compute() {
    let mut cache = HistoryCache::new();
    let request = cache.request();
    let a_to_b = edge("a", "b");
    cache.apply(request, layer("a", "b", "b"), Coverage::Final);

    assert!(cache.missing(&[a_to_b.clone()]).is_empty());
    assert_eq!(
        cache.missing(&[a_to_b, edge("r", "a")]),
        vec![edge("r", "a")]
    );
}

#[test]
fn provisional_layer_upgrades_to_final() {
    let mut cache = HistoryCache::new();
    let request = cache.request();
    let answer = layer("r", "a", "a");

    assert_eq!(
        cache.apply(request, answer.clone(), Coverage::Provisional),
        CacheStatus::Inserted
    );
    assert_eq!(cache.coverage(&edge("r", "a")), Some(Coverage::Provisional));

    assert_eq!(
        cache.apply(request, answer.clone(), Coverage::Final),
        CacheStatus::Upgraded
    );
    assert_eq!(cache.coverage(&edge("r", "a")), Some(Coverage::Final));
    assert_eq!(
        cache.apply(request, answer, Coverage::Final),
        CacheStatus::Unchanged
    );
}

#[test]
fn final_layers_are_immutable_by_revision_identity() {
    let mut cache = HistoryCache::new();
    let request = cache.request();

    let mut first = layer("r", "a", "a");
    first.record("x", ChangeKind::Added, "d1", "src/x.rs");
    let mut second = layer("r", "a", "a");
    second.record("x", ChangeKind::Changed, "d2", "src/x.rs");

    assert_eq!(
        cache.apply(request, first.clone(), Coverage::Final),
        CacheStatus::Inserted
    );
    assert_eq!(
        cache.apply(request, second, Coverage::Final),
        CacheStatus::Conflicting
    );
    assert_eq!(cache.layer(&edge("r", "a")), Some(&first));
}

#[test]
fn working_tree_cache_is_generation_scoped_while_revision_layers_survive() {
    let mut cache = HistoryCache::new();
    let request = cache.request();
    let revision_edge = edge("r", "a");
    let revision_layer = layer("r", "a", "a");
    cache.apply(request, revision_layer.clone(), Coverage::Final);

    let key = cache.working_key();
    let working_edge = EdgeKey::new(commit("a"), RevisionId::WorkingTree);
    let mut working = ChangeLayer::new(working_edge.clone(), RevisionId::WorkingTree);
    working.record("w", ChangeKind::Added, "dw", "src/w.rs");

    assert!(cache.set_working_tree(key, working.clone()));
    assert_eq!(cache.working_tree(key), Some(&working));

    let next = cache.bump_working();
    assert_ne!(next, key);
    // The old content generation is invalidated...
    assert_eq!(cache.working_tree(key), None);
    assert_eq!(cache.working_tree(next), None);
    assert!(!cache.set_working_tree(key, working.clone()));
    // ...but immutable revision layers are untouched.
    assert_eq!(cache.layer(&revision_edge), Some(&revision_layer));

    assert!(cache.set_working_tree(next, working.clone()));
    assert_eq!(cache.working_tree(next), Some(&working));
}

// ---- 6. temporary reveal composition -------------------------------------

#[test]
fn reveal_computes_ancestor_paths_without_mutating_base_expansion() {
    let dag = dag();
    let mut base = BTreeSet::new();
    base.insert("r".to_string());
    let before = base.clone();
    let changed = set(&["b"]);

    let result = reveal_for_changes(&dag, &base, &changed, RevealConfig::new(16));

    assert_eq!(base, before); // the user's base state is untouched
    assert_eq!(result.revealed, set(&["a", "b"]));
    assert_eq!(result.expanded, set(&["a", "b", "r"]));
    assert!(!result.capped);
}

#[test]
fn reveal_respects_cap_for_large_ranges() {
    let dag = dag();
    let base = BTreeSet::new();
    let changed = set(&["b", "c"]); // sorted: b first, its path is b, a, r

    let capped = reveal_for_changes(&dag, &base, &changed, RevealConfig::new(2));
    assert_eq!(capped.revealed, set(&["a", "b"]));
    assert!(capped.capped);

    let exact = reveal_for_changes(&dag, &base, &changed, RevealConfig::new(5));
    assert_eq!(exact.revealed, set(&["a", "b", "c", "r"]));
    assert!(!exact.capped);
}

// ---- adversarial cases added by review -----------------------------------

#[test]
fn missing_never_reports_working_tree_edges() {
    // `HistoryCache::missing` documents that working-tree edges are tracked
    // separately by generation key and are not reported for revision compute.
    let cache = HistoryCache::new();
    let working = EdgeKey::new(commit("a"), RevisionId::WorkingTree);
    assert!(cache.missing(&[working]).is_empty());
}

#[test]
fn compose_range_merge_with_ancestor_keeps_the_newer_current_version() {
    // r -> a -> b -> c, and `m` merges c with its own ancestor b. Since b is an
    // ancestor of c, c's snapshot already contains b's history, so unioning the
    // two parent snapshots (no merge edge is cached) must still yield c's
    // current content: the revert in c (d1), never b's older d2.
    let mut dag = HistoryDag::new();
    dag.insert("r", &[]);
    dag.insert("a", &["r"]);
    dag.insert("b", &["a"]);
    dag.insert("c", &["b"]);
    dag.insert("m", &["c", "b"]);

    let mut cache = LayerCache::new();
    let mut root = layer("r", "a", "a");
    root.record("x", ChangeKind::Added, "d1", "src/x.rs");
    cache.insert(root);
    let mut main = layer("a", "b", "b");
    main.record("x", ChangeKind::Changed, "d2", "src/x.rs");
    cache.insert(main);
    let mut revert = layer("b", "c", "c");
    revert.record("x", ChangeKind::Changed, "d1", "src/x.rs");
    cache.insert(revert);

    let from_c = compose_range(&dag, &cache, "r", "c");
    assert_eq!(from_c.latest("x").unwrap().digest, "d1");
    assert_eq!(from_c.latest("x").unwrap().origin, commit("c"));

    let from_m = compose_range(&dag, &cache, "r", "m");
    assert_eq!(from_m.stack("x").unwrap().len(), 2); // no duplicate stack entry
    assert_eq!(from_m.latest("x").unwrap().digest, "d1");
    assert_eq!(from_m.latest("x").unwrap().origin, commit("c"));
}

#[test]
fn reverted_content_becomes_latest_again_without_growing_the_stack() {
    // A later version replaces the earlier latest one, while a repeated digest
    // must not grow the stack: d1 -> d2 -> d1 leaves two distinct versions but
    // the current content is d1 again, introduced by c.
    let mut first = layer("r", "a", "a");
    first.record("x", ChangeKind::Added, "d1", "src/x.rs");
    let mut second = layer("a", "b", "b");
    second.record("x", ChangeKind::Changed, "d2", "src/x.rs");
    let mut third = layer("b", "c", "c");
    third.record("x", ChangeKind::Changed, "d1", "src/x.rs");

    let state = VersionState::compose([&first, &second, &third]);
    let stack = state.stack("x").unwrap();
    assert_eq!(stack.len(), 2);
    assert_eq!(state.latest("x").unwrap().digest, "d1");
    assert_eq!(state.latest("x").unwrap().origin, commit("c"));
}

#[test]
fn compose_range_ignores_cached_edges_from_before_the_base() {
    // r -> a -> b -> c, and the range starts at the base `b`. `m` merges `c`
    // with `a`, an ancestor of the base, so the a -> m edge is cached but lies
    // outside (b, m]. Taking it as the snapshot starts from a's state, which
    // the range deliberately does not have, and replays the pre-base a -> b
    // change (x d2) while it also pre-empts the in-range c -> m edge.
    let mut dag = HistoryDag::new();
    dag.insert("r", &[]);
    dag.insert("a", &["r"]);
    dag.insert("b", &["a"]);
    dag.insert("c", &["b"]);
    dag.insert("m", &["a", "c"]);

    let mut cache = LayerCache::new();
    let mut root = layer("r", "a", "a");
    root.record("x", ChangeKind::Added, "d1", "src/x.rs");
    cache.insert(root);
    let mut pre_base = layer("a", "b", "b");
    pre_base.record("x", ChangeKind::Changed, "d2", "src/x.rs");
    cache.insert(pre_base);
    let mut in_range = layer("b", "c", "c");
    in_range.record("y", ChangeKind::Added, "dy", "src/y.rs");
    cache.insert(in_range);

    // Both merge edges are cached. Relative to a, m carries x d2, y and z;
    // relative to c it only adds z.
    let mut from_ancestor = layer("a", "m", "m");
    from_ancestor.record("x", ChangeKind::Changed, "d2", "src/x.rs");
    from_ancestor.record("y", ChangeKind::Added, "dy", "src/y.rs");
    from_ancestor.record("z", ChangeKind::Added, "dz", "src/z.rs");
    cache.insert(from_ancestor);
    let mut from_in_range = layer("c", "m", "m");
    from_in_range.record("z", ChangeKind::Added, "dz", "src/z.rs");
    cache.insert(from_in_range);

    let state = compose_range(&dag, &cache, "b", "m");
    assert!(
        !state.contains("x"),
        "pre-base change leaked into the (b, m] range: {:?}",
        state.latest("x")
    );
    assert_eq!(state.latest("y").unwrap().digest, "dy");
    assert_eq!(state.latest("z").unwrap().digest, "dz");
}
