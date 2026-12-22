//! RED contract tests for Stage C: progressive range layers, multi-branch
//! version stacks, the Versions rail, affected paths and the range indicator.
//!
//! Stage A/B already provide the pure history core and the single-edge history
//! lens. These tests describe the Stage C additions and are expected to fail to
//! compile until they exist. Every new name is kept in this one module so the
//! compile error stays focused.
//!
//! # Intended API
//!
//! ```text
//! // src/history_view.rs
//! #[derive(Clone, Copy, Debug, PartialEq, Eq)]
//! pub(crate) enum RangeCoverage { Provisional, Final }
//!
//! #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
//! pub(crate) struct RangeProgress { pub answered: usize, pub total: usize }
//! impl RangeProgress {
//!     pub fn is_complete(&self) -> bool;
//!     pub fn coverage(&self) -> RangeCoverage;
//! }
//!
//! #[derive(Clone, Debug, PartialEq, Eq)]
//! pub(crate) struct StackInfo {
//!     pub node: String,
//!     pub count: usize,
//!     pub versions: Vec<NodeVersion>,
//!     pub current: usize,
//! }
//! impl StackInfo {
//!     pub fn front(&self) -> Option<&NodeVersion>; // the primary focus version
//! }
//!
//! #[derive(Clone, Debug, PartialEq, Eq)]
//! pub(crate) struct HistoryPath {
//!     pub node: String,
//!     pub path: String,
//!     pub kind: ChangeKind,
//! }
//!
//! #[derive(Clone, Debug, PartialEq, Eq)]
//! pub(crate) struct HistoryVersionEntry {
//!     pub branch: String,
//!     pub revision: RevisionId,
//!     pub digest: String,
//! }
//!
//! #[derive(Clone, Debug, PartialEq, Eq)]
//! pub(crate) struct HistoryVersions {
//!     pub node: String,
//!     pub entries: Vec<HistoryVersionEntry>,
//!     pub selected: Vec<usize>,
//! }
//!
//! impl HistoryView {
//!     /// (anchor, focus] edges, nearest focus first; a focus without an anchor
//!     /// stays the one parent -> focus edge.
//!     pub fn range_edges(&self, dag: &HistoryDag) -> Vec<EdgeKey>;
//!     pub fn range_progress(&self, dag: &HistoryDag) -> RangeProgress;
//!     pub fn range_coverage(&self, dag: &HistoryDag) -> RangeCoverage;
//!     /// Composed from cached layers in DAG order, however answers arrived.
//!     pub fn range_state(&self, dag: &HistoryDag) -> VersionState;
//!     pub fn range_marks(&self, dag: &HistoryDag) -> BTreeMap<String, ChangeKind>;
//!     /// Metadata only: node, path and change kind, never text bytes.
//!     pub fn range_paths(&self, dag: &HistoryDag) -> Vec<HistoryPath>;
//!     /// Primary range plus every secondary cursor's versions.
//!     pub fn contributed_state(&self, dag: &HistoryDag) -> VersionState;
//!     pub fn stack_info(&self, dag: &HistoryDag, node: &str) -> Option<StackInfo>;
//!     /// `<branch> · <change> · <position>/<total>` in listed (oldest first) order.
//!     pub fn breadcrumb(&self, dag: &HistoryDag) -> String;
//!     /// One generation for every missing edge of the current range.
//!     pub fn request_for_range(&mut self, dag: &HistoryDag) -> Option<RequestId>;
//! }
//!
//! // src/view.rs
//! impl AppView {
//!     pub fn history_stack(&self, node: &str) -> Option<StackInfo>;
//!     pub fn open_history_versions(&mut self, node: &str, cx: &mut Context<Self>);
//!     pub fn history_versions(&self) -> Option<&HistoryVersions>;
//!     pub fn select_history_version(&mut self, index: usize, cx: &mut Context<Self>);
//!     pub fn compare_history_versions(&mut self, from: usize, to: usize, cx: &mut Context<Self>);
//!     pub fn history_paths(&self) -> Vec<HistoryPath>;
//!     pub fn select_history_path(&mut self, path: &str, cx: &mut Context<Self>);
//! }
//!
//! // Painter ids the panel must grow: "history-breadcrumb",
//! // "history-range-status" and "history-stack-count:<node>".
//! ```

use std::collections::BTreeSet;

use crate::history::{
    ChangeKind, ChangeLayer, EdgeKey, HistoryDag, RequestId, RevisionId, VersionState,
};
use crate::history_view::{
    HistoryListing, HistoryPath, HistoryRow, HistoryView, RangeCoverage, RangeProgress, StackInfo,
};

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn commit(id: &str) -> RevisionId {
    RevisionId::commit(id)
}

fn edge(parent: &str, child: &str) -> EdgeKey {
    EdgeKey::new(commit(parent), commit(child))
}

fn row(revision: &str, parents: &[&str], branch: &str) -> HistoryRow {
    HistoryRow::new(revision, parents, branch, revision)
}

fn linear_history() -> HistoryView {
    let mut history = HistoryView::new();
    history.set_listing(HistoryListing::Ready(vec![
        row("r", &[], "main"),
        row("a", &["r"], "main"),
        row("b", &["a"], "main"),
        row("c", &["b"], "main"),
    ]));
    assert!(history.select_branch("main", "c"));
    history
}

/// `r -> a -> {b, c} -> m`: a merge with five edges in the range (r, m].
fn merge_history() -> HistoryView {
    let mut history = HistoryView::new();
    history.set_listing(HistoryListing::Ready(vec![
        row("r", &[], "main"),
        row("a", &["r"], "main"),
        row("b", &["a"], "main"),
        row("c", &["a"], "main"),
        row("m", &["b", "c"], "main"),
    ]));
    assert!(history.select_branch("main", "m"));
    history
}

fn layer(parent: &str, child: &str, node: &str, kind: ChangeKind, digest: &str) -> ChangeLayer {
    let mut layer = ChangeLayer::new(edge(parent, child), commit(child));
    layer.record(node, kind, digest, &format!("src/{node}.rs"));
    layer
}

fn answer(history: &mut HistoryView, request: RequestId, layer: ChangeLayer) {
    let status = history.apply_answer(request, layer);
    assert_ne!(
        status,
        crate::history::CacheStatus::Stale,
        "a current range answer must be accepted"
    );
}

// ---------------------------------------------------------------------------
// 1. Progressive range state
// ---------------------------------------------------------------------------

#[test]
fn range_edges_walk_nearest_focus_first_and_cover_every_merge_edge() {
    let mut history = merge_history();
    history.focus_revision("main", "m");
    history.set_anchor("main", commit("r"));
    let dag = history.dag();

    let edges = history.range_edges(&dag);
    assert_eq!(edges.len(), 5, "every edge in (r, m] is requested: {edges:?}");
    assert_eq!(
        &edges[..2],
        &[edge("b", "m"), edge("c", "m")],
        "the focus' own incoming edges come first"
    );
    assert_eq!(
        edges.last(),
        Some(&edge("r", "a")),
        "the edge farthest from the focus comes last"
    );
    let unique: BTreeSet<EdgeKey> = edges.iter().cloned().collect();
    assert_eq!(unique.len(), edges.len(), "no edge is requested twice");
}

#[test]
fn out_of_order_range_answers_compose_like_in_order_answers() {
    let dag = linear_history().dag();
    let first = layer("r", "a", "x", ChangeKind::Added, "d1");
    let second = layer("a", "b", "x", ChangeKind::Changed, "d2");

    let mut out_of_order = linear_history();
    out_of_order.focus_revision("main", "b");
    out_of_order.set_anchor("main", commit("r"));
    let request = out_of_order
        .request_for_range(&dag)
        .expect("the (r, b] range has two uncached edges");
    // The nearest edge answers first, the older one lands afterwards.
    answer(&mut out_of_order, request, second.clone());
    answer(&mut out_of_order, request, first.clone());
    let late = out_of_order.range_state(&dag);

    let mut in_order = linear_history();
    in_order.focus_revision("main", "b");
    in_order.set_anchor("main", commit("r"));
    let request = in_order.request_for_range(&dag).expect("same range");
    answer(&mut in_order, request, first);
    answer(&mut in_order, request, second);
    let early = in_order.range_state(&dag);

    assert_eq!(
        late.stack("x").map(|stack| stack.digests()),
        early.stack("x").map(|stack| stack.digests()),
        "arrival order must not change the composed history"
    );
    assert_eq!(late.summary(), early.summary());
    assert_eq!(late.latest("x").unwrap().digest, "d2");
    assert_eq!(late.latest("x").unwrap().origin, commit("b"));
}

#[test]
fn cached_range_seek_starts_no_new_request() {
    let mut history = linear_history();
    history.focus_revision("main", "b");
    history.set_anchor("main", commit("r"));
    let dag = history.dag();
    let request = history.request_for_range(&dag).expect("uncached range");
    answer(&mut history, request, layer("r", "a", "x", ChangeKind::Added, "d1"));
    answer(&mut history, request, layer("a", "b", "y", ChangeKind::Changed, "d2"));

    let marks = history.range_marks(&dag);
    assert!(
        history.request_for_range(&dag).is_none(),
        "a fully cached range must not bump a generation or start a compute"
    );
    assert_eq!(history.range_marks(&dag), marks, "a cached seek keeps the marks");
    assert_eq!(
        history.range_progress(&dag),
        RangeProgress {
            answered: 2,
            total: 2
        }
    );
}

#[test]
fn a_stale_range_answer_cannot_overwrite_a_newer_focus() {
    let mut history = linear_history();
    history.focus_revision("main", "b");
    history.set_anchor("main", commit("r"));
    let dag = history.dag();
    let old = history.request_for_range(&dag).expect("b's range needs compute");

    history.focus_revision("main", "c");
    let new = history.request_for_range(&dag).expect("c's range needs compute");

    assert_eq!(
        history.apply_answer(old, layer("r", "a", "x", ChangeKind::Added, "old")),
        crate::history::CacheStatus::Stale
    );
    assert!(
        !history.range_marks(&dag).contains_key("x"),
        "an answer from the old focus/generation must not paint"
    );

    answer(&mut history, new, layer("a", "c", "y", ChangeKind::Changed, "new"));
    assert_eq!(
        history.range_marks(&dag).get("y"),
        Some(&ChangeKind::Changed)
    );
    assert!(!history.range_marks(&dag).contains_key("x"));
}

#[test]
fn range_counts_stay_provisional_until_every_edge_is_covered() {
    let mut history = linear_history();
    history.focus_revision("main", "b");
    history.set_anchor("main", commit("r"));
    let dag = history.dag();
    let request = history.request_for_range(&dag).expect("uncached range");

    answer(&mut history, request, layer("r", "a", "x", ChangeKind::Added, "d1"));
    assert_eq!(
        history.range_progress(&dag),
        RangeProgress {
            answered: 1,
            total: 2
        }
    );
    assert_eq!(
        history.range_coverage(&dag),
        RangeCoverage::Provisional,
        "one cached edge is never a final answer"
    );
    assert_eq!(history.range_state(&dag).summary().nodes, 1);

    answer(&mut history, request, layer("a", "b", "y", ChangeKind::Added, "d2"));
    assert!(history.range_progress(&dag).is_complete());
    assert_eq!(history.range_coverage(&dag), RangeCoverage::Final);
    assert_eq!(history.range_state(&dag).summary().nodes, 2);
}

// ---------------------------------------------------------------------------
// 2. Range integration
// ---------------------------------------------------------------------------

#[test]
fn anchor_range_accumulates_versions_without_double_counting_a_merge() {
    let mut history = merge_history();
    history.focus_revision("main", "m");
    history.set_anchor("main", commit("r"));
    let dag = history.dag();
    let request = history.request_for_range(&dag).expect("uncached range");

    answer(&mut history, request, layer("r", "a", "x", ChangeKind::Added, "dx"));
    answer(&mut history, request, layer("a", "b", "y", ChangeKind::Added, "dy"));
    answer(&mut history, request, layer("a", "c", "z", ChangeKind::Added, "dz"));
    // Each merge edge describes the whole merge tree relative to one parent, so
    // both repeat content the other side already introduced.
    let mut from_b = ChangeLayer::new(edge("b", "m"), commit("m"));
    from_b.record("z", ChangeKind::Added, "dz", "src/z.rs");
    from_b.record("w", ChangeKind::Added, "dw", "src/w.rs");
    answer(&mut history, request, from_b);
    let mut from_c = ChangeLayer::new(edge("c", "m"), commit("m"));
    from_c.record("y", ChangeKind::Added, "dy", "src/y.rs");
    from_c.record("w", ChangeKind::Added, "dw", "src/w.rs");
    answer(&mut history, request, from_c);

    let state: VersionState = history.range_state(&dag);
    assert_eq!(state.summary().nodes, 4, "x, y, z, w once each");
    assert_eq!(state.summary().versions, 4, "one digest per node");
    assert_eq!(state.stack("y").unwrap().len(), 1);
    assert_eq!(state.stack("z").unwrap().len(), 1);
    assert_eq!(state.stack("w").unwrap().len(), 1);
    assert_eq!(state.latest("x").unwrap().origin, commit("a"));
}

#[test]
fn focus_only_range_is_one_edge_and_clearing_the_anchor_returns_it() {
    let mut history = linear_history();
    history.focus_revision("main", "b");
    let dag = history.dag();
    assert_eq!(history.range_edges(&dag), vec![edge("a", "b")]);

    history.set_anchor("main", commit("r"));
    assert_eq!(history.range_edges(&dag).len(), 2);

    history.clear_anchor("main");
    assert_eq!(
        history.range_edges(&dag),
        vec![edge("a", "b")],
        "clearing the anchor returns to the focus' own delta"
    );
}

// ---------------------------------------------------------------------------
// 3. Multi-branch contributions
// ---------------------------------------------------------------------------

/// Select `main` (primary) and `feature`, cache one edge for each cursor, and
/// leave `main` primary. Returns the history and the list DAG.
fn two_branch_history(primary_digest: &str, secondary_digest: &str) -> HistoryView {
    let mut history = HistoryView::new();
    history.set_listing(HistoryListing::Ready(vec![
        row("r", &[], "main"),
        row("a", &["r"], "main"),
        row("b", &["a"], "main"),
        row("c", &["a"], "feature"),
    ]));
    assert!(history.select_branch("main", "b"));
    assert!(history.select_branch("feature", "c"));
    let dag = history.dag();

    // Cache the secondary cursor's edge first, then the primary's.
    assert!(history.focus_revision("feature", "c"));
    assert!(history.set_primary("feature"));
    let request = history.request_for_focus(&dag).expect("feature edge");
    answer(
        &mut history,
        request,
        layer("a", "c", "x", ChangeKind::Changed, secondary_digest),
    );

    assert!(history.set_primary("main"));
    assert!(history.focus_revision("main", "b"));
    let request = history.request_for_focus(&dag).expect("main edge");
    answer(
        &mut history,
        request,
        layer("a", "b", "x", ChangeKind::Changed, primary_digest),
    );
    history
}

#[test]
fn secondary_branch_versions_feed_stacks_while_primary_topology_stays() {
    let history = two_branch_history("primary-digest", "secondary-digest");
    let dag = history.dag();
    assert_eq!(
        history.selection().topology_head(),
        Some("b"),
        "a secondary cursor never moves the primary topology"
    );

    let state = history.contributed_state(&dag);
    let stack = state.stack("x").expect("both cursors contribute x");
    assert_eq!(stack.len(), 2, "distinct digests stack");
    let info = history.stack_info(&dag, "x").expect("stack info");
    assert_eq!(info.count, 2);
    assert_eq!(
        info.front().map(|version| version.digest.as_str()),
        Some("primary-digest"),
        "the primary focus is the front card"
    );
    assert_eq!(
        info.front().map(|version| version.origin.clone()),
        Some(commit("b"))
    );
}

#[test]
fn identical_digests_from_two_branches_dedupe_to_one_version() {
    let history = two_branch_history("same-digest", "same-digest");
    let dag = history.dag();
    let state = history.contributed_state(&dag);
    let stack = state.stack("x").expect("x is present");
    assert_eq!(stack.len(), 1, "identical digests never grow a stack");
    let info = history.stack_info(&dag, "x").expect("stack info");
    assert_eq!(info.count, 1);
    assert_eq!(
        info.front().map(|version| version.origin.clone()),
        Some(commit("b")),
        "the primary focus's occurrence is the current one"
    );
}

// ---------------------------------------------------------------------------
// 4. Stack metadata and paths
// ---------------------------------------------------------------------------

#[test]
fn stack_info_is_metadata_only_and_fronts_the_current_version() {
    let mut history = linear_history();
    history.focus_revision("main", "b");
    history.set_anchor("main", commit("r"));
    let dag = history.dag();
    let request = history.request_for_range(&dag).expect("uncached range");
    answer(&mut history, request, layer("r", "a", "x", ChangeKind::Added, "d1"));
    answer(&mut history, request, layer("a", "b", "x", ChangeKind::Changed, "d2"));

    let info: StackInfo = history.stack_info(&dag, "x").expect("x has a stack");
    assert_eq!(info.node, "x");
    assert_eq!(info.count, 2);
    assert_eq!(info.versions.len(), 2);
    assert_eq!(
        info.front().map(|version| version.digest.as_str()),
        Some("d2"),
        "the newest answer is the front card"
    );
    assert!(history.stack_info(&dag, "missing").is_none());
}

#[test]
fn affected_paths_are_listed_as_metadata_without_text_bytes() {
    let mut history = linear_history();
    history.focus_revision("main", "b");
    history.set_anchor("main", commit("r"));
    let dag = history.dag();
    let request = history.request_for_range(&dag).expect("uncached range");
    answer(&mut history, request, layer("r", "a", "x", ChangeKind::Added, "d1"));
    let mut changed = ChangeLayer::new(edge("a", "b"), commit("b"));
    changed.record("y", ChangeKind::Changed, "d2", "src/y.rs");
    changed.record("z", ChangeKind::Removed, "", "src/z.rs");
    answer(&mut history, request, changed);

    let paths: Vec<HistoryPath> = history.range_paths(&dag);
    let by_path: std::collections::BTreeMap<&str, (&str, ChangeKind)> = paths
        .iter()
        .map(|entry| (entry.path.as_str(), (entry.node.as_str(), entry.kind)))
        .collect();
    assert_eq!(by_path.get("src/x.rs"), Some(&("x", ChangeKind::Added)));
    assert_eq!(by_path.get("src/y.rs"), Some(&("y", ChangeKind::Changed)));
    assert_eq!(by_path.get("src/z.rs"), Some(&("z", ChangeKind::Removed)));
    assert_eq!(paths.len(), 3, "one metadata row per affected path");
}

#[test]
fn breadcrumb_names_branch_change_and_position() {
    let mut history = linear_history();
    let dag = history.dag();
    history.focus_revision("main", "b");
    assert_eq!(
        history.breadcrumb(&dag),
        "main · b · 3/4",
        "the position is 1-based in listed (oldest first) order"
    );

    let order = ["r", "a", "b", "c"].map(str::to_string);
    history.next_change(&order).expect("c follows b");
    assert_eq!(history.breadcrumb(&dag), "main · c · 4/4");
}

#[test]
fn range_marks_keep_the_nearest_edge_fact_regardless_of_answer_order() {
    // The nearest edge (a -> b) answers first, the farther edge (r -> a)
    // afterwards. Marks must follow DAG order (nearest wins), not arrival order.
    let mut history = linear_history();
    history.focus_revision("main", "b");
    history.set_anchor("main", commit("r"));
    let dag = history.dag();
    let request = history.request_for_range(&dag).expect("uncached range");

    answer(
        &mut history,
        request,
        layer("a", "b", "x", ChangeKind::Changed, "near"),
    );
    answer(
        &mut history,
        request,
        layer("r", "a", "x", ChangeKind::Added, "far"),
    );

    assert_eq!(
        history.range_marks(&dag).get("x"),
        Some(&ChangeKind::Changed),
        "the nearest edge's fact must win even when an older edge answers later"
    );
    assert_eq!(
        history.range_state(&dag).latest("x").map(|v| v.digest.as_str()),
        Some("near"),
        "marks and composed state must agree"
    );
}

#[test]
fn a_conflicting_range_answer_never_paints_over_the_cached_layer() {
    let mut history = linear_history();
    history.focus_revision("main", "b");
    history.set_anchor("main", commit("r"));
    let dag = history.dag();
    let request = history.request_for_range(&dag).expect("uncached range");
    answer(
        &mut history,
        request,
        layer("a", "b", "x", ChangeKind::Changed, "d1"),
    );

    // A final layer for the same edge that disagrees is refused by the cache.
    let conflicting = layer("a", "b", "x", ChangeKind::Removed, "");
    assert_eq!(
        history.apply_answer(request, conflicting),
        crate::history::CacheStatus::Conflicting
    );
    assert_eq!(
        history.range_marks(&dag).get("x"),
        Some(&ChangeKind::Changed),
        "a refused answer must not paint its marks"
    );
    assert_eq!(
        history.range_state(&dag).latest("x").map(|v| v.digest.as_str()),
        Some("d1"),
        "the cached final layer is the only truth"
    );
}

#[test]
fn a_newly_prefetched_edge_updates_marks_and_retains_existing_ones() {
    let mut history = linear_history();
    history.focus_revision("main", "b");
    history.set_anchor("main", commit("r"));
    let dag = history.dag();
    let request = history.request_for_range(&dag).expect("uncached range");

    answer(&mut history, request, layer("a", "b", "y", ChangeKind::Changed, "d2"));
    assert_eq!(
        history.range_marks(&dag).get("y"),
        Some(&ChangeKind::Changed)
    );

    answer(&mut history, request, layer("r", "a", "x", ChangeKind::Added, "d1"));
    let marks = history.range_marks(&dag);
    assert_eq!(marks.get("x"), Some(&ChangeKind::Added));
    assert_eq!(
        marks.get("y"),
        Some(&ChangeKind::Changed),
        "the earlier prefetched edge is retained"
    );
}

// ---------------------------------------------------------------------------
// 5. AppView: Versions rail, Compare action, path click and painter state
// ---------------------------------------------------------------------------

#[cfg(test)]
mod ui {
    use std::collections::BTreeMap;
    use std::collections::BTreeSet;
    use std::fs;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    use deccy::record::{Kind, Record};
    use deccy::store::{self, Node};

    use super::{commit, layer, row};
    use crate::diff_engine::DiffSide;
    use crate::diff_view::TextDiffState;
    use crate::history::{ChangeKind, RevisionId};
    use crate::history_view::{HistoryListing, HistoryPath, RangeCoverage, StackInfo};
    use crate::view::AppView;

    static NEXT_STORE: AtomicUsize = AtomicUsize::new(0);

    struct Store {
        root: PathBuf,
        node: String,
    }

    impl Store {
        fn new(name: &str, nodes: &[char]) -> Store {
            let unique = format!(
                "deccy-gui-history-range-{name}-{}-{}-{}",
                std::process::id(),
                NEXT_STORE.fetch_add(1, Ordering::Relaxed),
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map_or(0, |elapsed| elapsed.as_nanos())
            );
            let root = std::env::temp_dir().join(unique);
            if root.exists() {
                fs::remove_dir_all(&root).expect("remove stale temp store");
            }
            fs::create_dir_all(&root).expect("create temp root");
            store::init(&root).expect("init the deccy store layout");
            for letter in nodes {
                let node = decision(&id(*letter), &format!("node {letter}"));
                store::write_node(&root, &node).expect("write node");
            }
            Store {
                root,
                node: id(*nodes.first().expect("at least one node")),
            }
        }

        fn path(&self) -> &std::path::Path {
            &self.root
        }
    }

    impl Drop for Store {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    fn id(letter: char) -> String {
        letter.to_string().repeat(32)
    }

    fn decision(id: &str, title: &str) -> Node {
        let record = Record::new(
            BTreeMap::new(),
            id,
            Kind::Decision,
            "text",
            None,
            title,
            Vec::new(),
            Vec::new(),
        )
        .expect("valid decision record");
        Node {
            record,
            rationale: None,
        }
    }

    fn history_init(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            gpui::init(cx);
            gpui::component::init(cx);
            crate::theme::install(cx);
        });
    }

    macro_rules! history_mount {
        ($cx:expr, $root:expr) => {{
            use gpui::AppContext as _;
            use std::cell::RefCell;
            use std::rc::Rc;
            let root = $root;
            let captured = Rc::new(RefCell::new(None));
            let capture = captured.clone();
            let (_, cx) = $cx.add_window_view(move |window, app| {
                let view = app.new(|cx| AppView::new(root.clone(), None, window, cx));
                *capture.borrow_mut() = Some(view.clone());
                gpui::component::Root::new(view, window, app)
            });
            let view = captured.borrow().clone().expect("capture AppView");
            (view, cx)
        }};
    }

    fn history_paint(cx: &mut gpui::VisualTestContext) {
        for _ in 0..3 {
            cx.update(|window, cx| {
                window.draw(cx).clear(cx);
            });
        }
    }

    fn painted_texts(cx: &mut gpui::VisualTestContext) -> Vec<String> {
        use gpui::test::TestQueryExt as _;
        cx.update(|window, _| {
            let mut strings: Vec<String> = gpui::base::test_support::texts(window)
                .into_iter()
                .map(|text| text.text().to_string())
                .collect();
            for element in window.elements() {
                strings.extend(element.label().map(str::to_string));
                strings.extend(element.value().map(str::to_string));
                strings.extend(element.description().map(str::to_string));
            }
            strings
        })
    }

    fn any_contains(texts: &[String], needle: &str) -> bool {
        texts
            .iter()
            .any(|text| text.to_lowercase().contains(&needle.to_lowercase()))
    }

    fn painted_id_present(cx: &mut gpui::VisualTestContext, id: &str) -> bool {
        use gpui::test::TestWindowExt as _;
        cx.update(|window, _| window.try_find(id.to_string()).is_some())
    }

    /// Focus `b` with an `r` anchor and cache `d1` then `d2` for one node.
    fn anchored_two_versions(view: &gpui::Entity<AppView>, cx: &mut gpui::VisualTestContext, node: &str) {
        view.update(cx, |view, cx| {
            view.history_mut().set_listing(HistoryListing::Ready(vec![
                row("r", &[], "main"),
                row("a", &["r"], "main"),
                row("b", &["a"], "main"),
            ]));
            view.select_history_branch("main", "b", cx);
            view.focus_history_revision("main", "b", cx);
            view.history_mut().set_anchor("main", commit("r"));
            let dag = view.history().dag();
            let request = view
                .history_mut()
                .request_for_range(&dag)
                .expect("uncached range");
            view.history_mut().apply_answer(
                request,
                layer("r", "a", node, ChangeKind::Changed, "d1"),
            );
            view.history_mut().apply_answer(
                request,
                layer("a", "b", node, ChangeKind::Changed, "d2"),
            );
        });
    }

    #[gpui::test]
    fn versions_rail_lists_branch_and_commit_and_opens_compare_without_moving_cursor(
        cx: &mut gpui::TestAppContext,
    ) {
        history_init(cx);
        let store = Store::new("versions-rail", &['x']);
        let node = store.node.clone();
        let (view, mut cx) = history_mount!(cx, store.path().to_path_buf());
        history_paint(&mut cx);
        anchored_two_versions(&view, &mut cx, &node);

        let before = view.read_with(cx, |view: &AppView, _| view.history().focus());
        view.update(cx, |view, cx| view.open_history_versions(&node, cx));

        let rail = view.read_with(cx, |view: &AppView, _| {
            view.history_versions().cloned()
        });
        let rail = rail.expect("opening a stack exposes the Versions rail");
        assert_eq!(rail.node, node);
        assert_eq!(rail.entries.len(), 2, "one row per distinct version");
        assert!(
            rail.entries.iter().all(|entry| entry.branch == "main"),
            "each row names its branch: {rail:?}"
        );
        let revisions: BTreeSet<RevisionId> =
            rail.entries.iter().map(|entry| entry.revision.clone()).collect();
        assert_eq!(
            revisions,
            [commit("a"), commit("b")].into_iter().collect(),
            "each row names the commit that introduced the version"
        );
        assert_eq!(
            view.read_with(cx, |view: &AppView, _| view.history().focus()),
            before,
            "opening Versions does not move the history cursor"
        );

        view.update(cx, |view, cx| {
            view.select_history_version(0, cx);
            view.select_history_version(1, cx);
            view.compare_history_versions(0, 1, cx);
        });
        let (open, sides, after, mutable) = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                (
                    view.compare_open(),
                    view.diff
                        .as_ref()
                        .map(|diff| (diff.request.from.clone(), diff.request.to.clone())),
                    view.history().focus(),
                    view.can_mutate(),
                )
            })
        });
        assert!(open, "the compare action opens the explicit Compare view");
        let (from, to) = sides.expect("Compare has a request");
        let sides = [from, to];
        for wanted in [
            DiffSide::Revision("a".into()),
            DiffSide::Revision("b".into()),
        ] {
            assert!(sides.contains(&wanted), "Compare names both versions: {sides:?}");
        }
        assert_eq!(after, before, "comparing versions does not move the cursor");
        assert!(
            !mutable,
            "a historical stack stays read-only; conflict actions are a later stage"
        );
    }

    #[gpui::test]
    fn expansion_is_shared_by_node_id_across_stack_versions(
        cx: &mut gpui::TestAppContext,
    ) {
        history_init(cx);
        let store = Store::new("shared-expansion", &['x']);
        let node = store.node.clone();
        let (view, mut cx) = history_mount!(cx, store.path().to_path_buf());
        history_paint(&mut cx);
        anchored_two_versions(&view, &mut cx, &node);

        view.update(cx, |view, cx| {
            let model = view.model.clone().expect("model loaded");
            assert!(view.expansion.expand(&model, &node));
            view.open_history_versions(&node, cx);
            view.select_history_version(0, cx);
            view.select_history_version(1, cx);
        });
        let (expanded, rail_node) = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                (
                    view.expansion.is_expanded(&node),
                    view.history_versions().map(|rail| rail.node.clone()),
                )
            })
        });
        assert!(
            expanded,
            "both versions are the same node id, so one expansion serves them all"
        );
        assert_eq!(rail_node.as_deref(), Some(node.as_str()));
    }

    #[gpui::test]
    fn clicking_a_path_selects_reveals_and_opens_the_lazy_text_diff(
        cx: &mut gpui::TestAppContext,
    ) {
        history_init(cx);
        let store = Store::new("path-click", &['x']);
        let node = store.node.clone();
        let (view, mut cx) = history_mount!(cx, store.path().to_path_buf());
        history_paint(&mut cx);

        view.update(cx, |view, cx| {
            view.history_mut().set_listing(HistoryListing::Ready(vec![
                row("r", &[], "main"),
                row("a", &["r"], "main"),
                row("b", &["a"], "main"),
            ]));
            view.select_history_branch("main", "b", cx);
            view.focus_history_revision("main", "b", cx);
            let dag = view.history().dag();
            let request = view
                .history_mut()
                .request_for_focus(&dag)
                .expect("b needs compute");
            view.history_mut().apply_answer(
                request,
                layer("a", "b", &node, ChangeKind::Changed, "d2"),
            );
        });

        let paths: Vec<HistoryPath> = view.read_with(cx, |view: &AppView, _| view.history_paths());
        assert_eq!(paths.len(), 1);
        assert_eq!(paths[0].path, format!("src/{node}.rs"));
        assert_eq!(paths[0].node, node);
        assert_eq!(paths[0].kind, ChangeKind::Changed);

        let pre = view.read_with(cx, |view: &AppView, _| {
            (
                view.history().focus(),
                view.diff_text_viewer.clone(),
                view.history_lens.as_ref().map(|lens| lens.text.len()),
            )
        });
        assert_eq!(pre.0, commit("b"));
        assert!(pre.1.is_none(), "the text diff is not loaded before a click");
        assert_eq!(pre.2, Some(0), "no text bytes are precomputed");

        view.update(cx, |view, cx| view.select_history_path(&format!("src/{node}.rs"), cx));

        let post = view.read_with(cx, |view: &AppView, _| {
            (
                view.selected.clone(),
                view.diff_text_viewer.clone(),
                view.history().focus(),
                view.history_lens
                    .as_ref()
                    .and_then(|lens| lens.text.values().find_map(|state| match state {
                        TextDiffState::Ready(_) => Some(true),
                        _ => None,
                    })),
            )
        });
        assert_eq!(post.0.as_deref(), Some(node.as_str()), "the path reveals its node");
        assert!(post.1.is_some(), "the click opens the existing text-diff viewer");
        assert_eq!(post.2, commit("b"), "the history cursor stays put");
        assert_ne!(
            post.3,
            Some(true),
            "the text diff loads lazily, not from precomputed history metadata"
        );
    }

    #[gpui::test]
    fn clicking_a_path_in_the_history_lens_finishes_its_lazy_text_load(
        cx: &mut gpui::TestAppContext,
    ) {
        history_init(cx);
        let store = Store::new("path-click-loads", &['x']);
        let node = store.node.clone();
        let (view, mut cx) = history_mount!(cx, store.path().to_path_buf());
        history_paint(&mut cx);

        view.update(cx, |view, cx| {
            view.history_mut().set_listing(HistoryListing::Ready(vec![
                row("r", &[], "main"),
                row("a", &["r"], "main"),
                row("b", &["a"], "main"),
            ]));
            view.select_history_branch("main", "b", cx);
            view.focus_history_revision("main", "b", cx);
            let dag = view.history().dag();
            let request = view
                .history_mut()
                .request_for_focus(&dag)
                .expect("b needs compute");
            view.history_mut().apply_answer(
                request,
                layer("a", "b", &node, ChangeKind::Changed, "d2"),
            );
            // The focus lens has no cached full result here; stop its in-flight
            // compute so the click is the only thing that could start a load.
            view.history_lens_task = None;
            view.select_history_path(&format!("src/{node}.rs"), cx);
        });

        // A lazy load may be in flight right after the click, but it must finish
        // (ready or refused) instead of staying `Loading` forever.
        cx.run_until_parked();
        let key = format!("claim:{node}:src/{node}.rs");
        let state = view.read_with(cx, |view: &AppView, _| {
            view.history_lens
                .as_ref()
                .and_then(|lens| lens.text.get(&key).cloned())
        });
        assert!(
            matches!(state, Some(TextDiffState::Ready(_)) | Some(TextDiffState::Failed(_))),
            "the path click must resolve its lazy text diff, got {state:?}"
        );
    }

    #[gpui::test]
    fn panel_paints_breadcrumb_provisional_then_final_and_the_stack_count(
        cx: &mut gpui::TestAppContext,
    ) {
        history_init(cx);
        let store = Store::new("range-paint", &['x']);
        let node = store.node.clone();
        let (view, mut cx) = history_mount!(cx, store.path().to_path_buf());
        history_paint(&mut cx);

        view.update(cx, |view, cx| {
            view.history_mut().set_listing(HistoryListing::Ready(vec![
                row("r", &[], "main"),
                row("a", &["r"], "main"),
                row("b", &["a"], "main"),
                row("c", &["b"], "main"),
            ]));
            view.select_history_branch("main", "b", cx);
            view.focus_history_revision("main", "b", cx);
            view.history_mut().set_anchor("main", commit("r"));
            let dag = view.history().dag();
            let request = view
                .history_mut()
                .request_for_range(&dag)
                .expect("uncached range");
            view.history_mut().apply_answer(
                request,
                layer("r", "a", &node, ChangeKind::Changed, "d1"),
            );
            view.history_mut().apply_answer(
                request,
                layer("a", "b", &node, ChangeKind::Changed, "d2"),
            );
        });
        history_paint(&mut cx);

        assert!(
            painted_id_present(&mut cx, "history-breadcrumb"),
            "the panel paints the branch · change · position breadcrumb"
        );
        assert!(
            painted_id_present(&mut cx, "history-range-status"),
            "the panel paints the range coverage indicator"
        );
        let texts = painted_texts(&mut cx);
        assert!(
            any_contains(&texts, "main · b · 3/4"),
            "breadcrumb text: {texts:?}"
        );
        assert!(
            any_contains(&texts, "final"),
            "a fully covered range is final: {texts:?}"
        );
        assert!(
            painted_id_present(&mut cx, &format!("history-stack-count:{node}")),
            "a node with two distinct versions shows a stack count"
        );

        // A fresh (partially prefetched) range is provisional, never a partial final.
        // (a, c] keeps the answered a -> b edge but still misses b -> c.
        view.update(cx, |view, cx| {
            view.history_mut().set_anchor("main", commit("a"));
            view.focus_history_revision("main", "c", cx);
        });
        history_paint(&mut cx);
        let texts = painted_texts(&mut cx);
        assert!(
            any_contains(&texts, "provisional"),
            "an incomplete range shows loading/provisional counts: {texts:?}"
        );
        assert_eq!(
            view.read_with(cx, |view: &AppView, _| view.history().range_coverage(&view.history().dag())),
            RangeCoverage::Provisional
        );
        let _: Option<StackInfo> = view.read_with(cx, |view: &AppView, _| {
            view.history_stack(&node)
        });
    }
}

/// Moving the focus to a range whose edges are all cached starts no new
/// generation, so the answers prefetched for the previous range must still be
/// dropped: they describe edges outside the current range and must never paint.
#[test]
fn a_focus_change_to_a_fully_cached_range_drops_the_old_prefetch_marks() {
    let mut history = merge_history();
    history.focus_revision("main", "m");
    history.set_anchor("main", commit("r"));
    let dag = history.dag();
    let request = history.request_for_range(&dag).expect("uncached range");
    for (parent, child, node) in [
        ("r", "a", "ra"),
        ("a", "b", "ab"),
        ("a", "c", "ac"),
        ("b", "m", "mb"),
        ("c", "m", "mc"),
    ] {
        answer(
            &mut history,
            request,
            layer(parent, child, node, ChangeKind::Added, node),
        );
    }
    history.focus_revision("main", "b");
    assert_eq!(
        history.range_coverage(&dag),
        RangeCoverage::Final,
        "both (r, b] edges are cached, so the new range needs no prefetch"
    );
    let marks = history.range_marks(&dag);
    let state = history.range_state(&dag);
    assert_eq!(
        marks.keys().cloned().collect::<Vec<_>>(),
        state.nodes().map(str::to_string).collect::<Vec<_>>(),
        "marks must describe only the current (r, b] range"
    );
}
