//! RED contract tests for Stage B: the persistent history panel, the graph
//! history lens, Compare separation, scope guards and temporary auto-reveal.
//!
//! `src/history_view.rs` does not exist yet, so this file is expected to fail
//! to compile until the implementer creates it with the API described below.
//! The tests deliberately keep all new names in this one module so the
//! compile error stays focused.
//!
//! # Intended API
//!
//! ```text
//! // src/history_view.rs
//! pub(crate) struct HistoryRow {
//!     pub revision: String,
//!     pub parents: Vec<String>,
//!     pub branch: String,
//!     pub summary: String,
//! }
//! impl HistoryRow {
//!     pub fn new(revision: &str, parents: &[&str], branch: &str, summary: &str) -> Self;
//! }
//!
//! pub(crate) enum HistoryListing { Idle, Loading, Ready(Vec<HistoryRow>), Failed(String) }
//!
//! pub(crate) enum HistoryScope { WorkingTree, Revision(RevisionId) }
//! impl HistoryScope {
//!     pub fn is_working_tree(&self) -> bool;
//! }
//!
//! pub(crate) struct HistoryView;
//! impl HistoryView {
//!     pub fn new() -> Self;                       // expanded by default
//!     pub fn is_collapsed(&self) -> bool;
//!     pub fn toggle_collapsed(&mut self);
//!     pub fn listing(&self) -> &HistoryListing;
//!     pub fn set_listing(&mut self, listing: HistoryListing);
//!
//!     pub fn select_branch(&mut self, branch: &str, head: &str) -> bool;
//!     pub fn set_primary(&mut self, branch: &str) -> bool;
//!     pub fn selected_branches(&self) -> Vec<&str>; // primary first, then secondary sorted
//!     pub fn selection(&self) -> &HistorySelection;
//!
//!     pub fn focus(&self) -> RevisionId;          // primary cursor focus; WorkingTree by default
//!     pub fn scope(&self) -> HistoryScope;
//!     pub fn allows_mutation(&self) -> bool;      // true only for the working tree
//!     pub fn focus_revision(&mut self, branch: &str, revision: &str) -> bool;
//!     pub fn focus_working_tree(&mut self, branch: &str) -> bool;
//!     pub fn set_anchor(&mut self, branch: &str, anchor: RevisionId) -> bool;
//!     pub fn clear_anchor(&mut self, branch: &str) -> bool;
//!
//!     pub fn dag(&self) -> HistoryDag;            // from the last successful listing
//!     pub fn lens_request(&self, dag: &HistoryDag) -> Option<(RevisionId, RevisionId)>;
//!     pub fn lens_edges(&self, dag: &HistoryDag) -> Vec<EdgeKey>;
//!     pub fn pending_edges(&self, dag: &HistoryDag) -> Vec<EdgeKey>;
//!     pub fn request_for_focus(&mut self, dag: &HistoryDag) -> Option<RequestId>;
//!     pub fn apply_answer(&mut self, request: RequestId, layer: ChangeLayer) -> CacheStatus;
//!     pub fn cached_layer(&self, edge: &EdgeKey) -> Option<&ChangeLayer>;
//!     pub fn lens_marks(&self, dag: &HistoryDag) -> BTreeMap<String, ChangeKind>;
//!
//!     pub fn previous_change(&mut self, revisions: &[String]) -> Option<RevisionId>;
//!     pub fn next_change(&mut self, revisions: &[String]) -> Option<RevisionId>;
//!     pub fn reveal(
//!         &self,
//!         dag: &HistoryDag,
//!         base: &BTreeSet<String>,
//!         config: RevealConfig,
//!     ) -> RevealResult;
//! }
//!
//! // src/view.rs
//! impl AppView {
//!     pub(crate) fn history(&self) -> &HistoryView;
//!     pub(crate) fn history_mut(&mut self) -> &mut HistoryView;
//!     pub(crate) fn toggle_history_panel(&mut self, cx: &mut Context<Self>);
//!     pub(crate) fn select_history_branch(&mut self, branch: &str, head: &str, cx: &mut Context<Self>);
//!     pub(crate) fn focus_history_revision(&mut self, branch: &str, revision: &str, cx: &mut Context<Self>);
//!     pub(crate) fn focus_history_working_tree(&mut self, cx: &mut Context<Self>);
//!     pub(crate) fn apply_history_focus(&mut self, cx: &mut Context<Self>);
//!     pub(crate) fn open_compare(&mut self, cx: &mut Context<Self>);
//!     pub(crate) fn close_compare(&mut self, cx: &mut Context<Self>);
//!     pub(crate) fn compare_open(&self) -> bool;
//!     pub(crate) fn can_mutate(&self) -> bool;    // scope guard for validate/repin/agent/...
//!     pub(crate) fn history_auto_expansion(&self) -> BTreeSet<String>;
//! }
//! ```

use std::collections::BTreeSet;

use crate::history::{
    CacheStatus, ChangeKind, ChangeLayer, EdgeKey, HistoryDag, RevealConfig, RevisionId,
};
use crate::history_view::{HistoryListing, HistoryRow, HistoryScope, HistoryView};

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn commit(id: &str) -> RevisionId {
    RevisionId::commit(id)
}

fn edge(parent: &str, child: &str) -> EdgeKey {
    EdgeKey::new(commit(parent), commit(child))
}

fn set(items: &[&str]) -> BTreeSet<String> {
    items.iter().map(|item| item.to_string()).collect()
}

fn row(revision: &str, parents: &[&str], branch: &str) -> HistoryRow {
    HistoryRow::new(revision, parents, branch, revision)
}

/// A linear `r -> a -> b -> c` listing on `main`, head `c`.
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

fn layer(parent: &str, child: &str, node: &str, kind: ChangeKind, digest: &str) -> ChangeLayer {
    let mut layer = ChangeLayer::new(edge(parent, child), commit(child));
    layer.record(node, kind, digest, &format!("src/{node}.rs"));
    layer
}

// ---------------------------------------------------------------------------
// 1. Persistent, collapsible panel state
// ---------------------------------------------------------------------------

#[test]
fn history_panel_starts_expanded_and_collapses_without_losing_focus() {
    let mut history = linear_history();
    assert!(
        !history.is_collapsed(),
        "the history panel is persistent and expanded by default"
    );

    history.focus_revision("main", "b");
    history.toggle_collapsed();
    assert!(history.is_collapsed());
    assert_eq!(
        history.focus(),
        commit("b"),
        "collapsing is presentation only"
    );

    history.toggle_collapsed();
    assert!(!history.is_collapsed());
    assert_eq!(history.focus(), commit("b"));
}

#[test]
fn default_focus_is_working_tree_and_focus_returns_to_it() {
    let mut history = linear_history();
    assert_eq!(history.focus(), RevisionId::WorkingTree);
    assert_eq!(history.scope(), HistoryScope::WorkingTree);
    assert!(history.allows_mutation(), "the working tree is writable");

    assert!(history.focus_revision("main", "b"));
    assert_eq!(history.focus(), commit("b"));
    assert_eq!(history.scope(), HistoryScope::Revision(commit("b")));
    assert!(
        !history.allows_mutation(),
        "a historical focus is read-only"
    );

    assert!(history.focus_working_tree("main"));
    assert_eq!(history.focus(), RevisionId::WorkingTree);
    assert_eq!(history.scope(), HistoryScope::WorkingTree);
    assert!(history.allows_mutation());
}

// ---------------------------------------------------------------------------
// 2. Branch selection: primary topology plus secondary cursors
// ---------------------------------------------------------------------------

#[test]
fn selecting_branches_keeps_primary_topology_and_each_cursor_independent() {
    let mut history = HistoryView::new();
    assert!(history.select_branch("main", "m"));
    assert!(history.select_branch("feature", "c"));
    assert_eq!(history.selected_branches(), vec!["main", "feature"]);

    // A secondary branch's focus moves without moving the primary's.
    assert!(history.focus_revision("feature", "c"));
    assert_eq!(history.focus(), RevisionId::WorkingTree);
    assert_eq!(history.selection().topology_head(), Some("m"));

    // Promoting it makes its focus the lens focus; main's cursor is untouched.
    assert!(history.set_primary("feature"));
    assert_eq!(history.focus(), commit("c"));
    assert_eq!(history.scope(), HistoryScope::Revision(commit("c")));
    assert_eq!(
        history.selection().focus("main"),
        Some(&RevisionId::WorkingTree)
    );
    assert_eq!(history.selection().topology_head(), Some("c"));
}

// ---------------------------------------------------------------------------
// 3. The lens request: parent (or anchor) -> focus, never Compare
// ---------------------------------------------------------------------------

#[test]
fn focus_commit_requests_parent_to_focus_and_an_anchor_overrides_the_base() {
    let mut history = linear_history();
    let dag = history.dag();

    history.focus_revision("main", "b");
    assert_eq!(history.lens_request(&dag), Some((commit("a"), commit("b"))));

    assert!(history.set_anchor("main", commit("r")));
    assert_eq!(history.lens_request(&dag), Some((commit("r"), commit("b"))));

    assert!(history.clear_anchor("main"));
    assert_eq!(history.lens_request(&dag), Some((commit("a"), commit("b"))));

    // A root has no parent to compare against, but is still a revision focus.
    history.focus_revision("main", "r");
    assert_eq!(history.lens_request(&dag), None);
    assert_eq!(history.scope(), HistoryScope::Revision(commit("r")));
}

#[test]
fn working_tree_focus_requests_head_to_working_tree_and_stays_mutable() {
    let mut history = linear_history();
    let dag = history.dag();

    assert!(history.focus_working_tree("main"));
    assert_eq!(
        history.lens_request(&dag),
        Some((commit("c"), RevisionId::WorkingTree)),
        "working-tree focus layers the uncommitted pseudo-change over the head"
    );
    assert_eq!(history.scope(), HistoryScope::WorkingTree);
    assert!(history.allows_mutation());
    assert!(
        history.pending_edges(&dag).is_empty(),
        "working-tree content is generation-scoped, not a revision compute"
    );
}

/// JUDGE (Stage B): working-tree content is generation-scoped, but a generation
/// is not a head. Selecting another branch changes the pseudo-change from
/// `old head -> working tree` to `new head -> working tree` without bumping the
/// generation, and `HistoryView::cached_layer` returns the stored working layer
/// for *any* working edge. The old head's marks then paint on the new head.
#[test]
fn a_cached_working_layer_is_scoped_to_its_head_not_only_its_generation() {
    let mut history = HistoryView::new();
    history.set_listing(HistoryListing::Ready(vec![
        row("r", &[], "main"),
        row("a", &["r"], "main"),
        row("c", &["a"], "main"),
        row("f", &["c"], "feature"),
    ]));
    assert!(history.select_branch("main", "c"));
    assert!(history.select_branch("feature", "f"));
    assert!(history.focus_working_tree("main"));

    let key = history.working_key();
    let mut working = ChangeLayer::new(
        EdgeKey::new(commit("c"), RevisionId::WorkingTree),
        RevisionId::WorkingTree,
    );
    working.record("x", ChangeKind::Changed, "d", "src/x.rs");
    assert!(history.set_working_layer(key, working));

    assert!(history.set_primary("feature"));
    let dag = history.dag();
    assert_eq!(
        history.lens_request(&dag),
        Some((commit("f"), RevisionId::WorkingTree)),
        "the primary cursor's head is the working pseudo-change's base"
    );
    assert!(
        history
            .cached_layer(&EdgeKey::new(commit("f"), RevisionId::WorkingTree))
            .is_none(),
        "the cached working layer belongs to head c, not f"
    );
    assert!(
        history.lens_marks(&dag).is_empty(),
        "an old head's marks must not paint on the new head's pseudo-change"
    );
}

// ---------------------------------------------------------------------------
// 4. Previous / next change and return to the working tree
// ---------------------------------------------------------------------------

#[test]
fn previous_and_next_change_step_the_focus_within_revision_order() {
    let mut history = linear_history();
    let order = ["r", "a", "b", "c"].map(str::to_string);

    history.focus_revision("main", "b");
    assert_eq!(history.previous_change(&order), Some(commit("a")));
    assert_eq!(history.focus(), commit("a"));
    assert_eq!(history.previous_change(&order), Some(commit("r")));
    assert_eq!(
        history.previous_change(&order),
        None,
        "no change before the root"
    );

    assert_eq!(history.next_change(&order), Some(commit("a")));
    assert_eq!(history.next_change(&order), Some(commit("b")));
    assert_eq!(history.next_change(&order), Some(commit("c")));
    assert_eq!(
        history.next_change(&order),
        None,
        "no change after the head"
    );
    assert_eq!(history.focus(), commit("c"));

    history.focus_working_tree("main");
    assert_eq!(history.focus(), RevisionId::WorkingTree);
}

// ---------------------------------------------------------------------------
// 5. Cache reuse and stale answers
// ---------------------------------------------------------------------------

#[test]
fn cached_focus_needs_no_new_request_and_a_stale_answer_cannot_overwrite_it() {
    let mut history = linear_history();
    let dag = history.dag();

    history.focus_revision("main", "b");
    assert_eq!(history.pending_edges(&dag), vec![edge("a", "b")]);
    let request = history
        .request_for_focus(&dag)
        .expect("an uncached edge needs one request");
    assert_eq!(
        history.apply_answer(request, layer("a", "b", "x", ChangeKind::Changed, "d2")),
        CacheStatus::Inserted
    );
    assert!(history.pending_edges(&dag).is_empty());
    assert!(
        history.request_for_focus(&dag).is_none(),
        "re-selecting a cached focus must not start a new compute"
    );
    assert_eq!(
        history.lens_marks(&dag).get("x"),
        Some(&ChangeKind::Changed)
    );

    // Leaving and returning to the same focus is a cache hit.
    history.focus_revision("main", "a");
    history.focus_revision("main", "b");
    assert!(history.pending_edges(&dag).is_empty());
    assert!(history.request_for_focus(&dag).is_none());

    // A request overtaken by a newer focus is rejected, and its layer is not cached.
    history.focus_revision("main", "a");
    let stale = history.request_for_focus(&dag).expect("a needs compute");
    history.focus_revision("main", "c");
    let _newer = history.request_for_focus(&dag).expect("c needs compute");
    history.focus_revision("main", "b");
    assert!(history.pending_edges(&dag).is_empty());
    assert_eq!(
        history.apply_answer(stale, layer("r", "a", "y", ChangeKind::Added, "dy")),
        CacheStatus::Stale
    );
    assert!(history.cached_layer(&edge("r", "a")).is_none());
    assert_eq!(
        history.lens_marks(&dag).get("x"),
        Some(&ChangeKind::Changed),
        "the stale answer must not overwrite the lens"
    );
}

// ---------------------------------------------------------------------------
// 6. Temporary reveal over the user's base expansion
// ---------------------------------------------------------------------------

#[test]
fn reveal_composes_changed_paths_without_mutating_base_and_restores_on_working_tree() {
    let mut history = linear_history();
    let dag = history.dag();

    history.focus_revision("main", "b");
    let request = history.request_for_focus(&dag).expect("b needs compute");
    history.apply_answer(request, layer("a", "b", "x", ChangeKind::Changed, "d2"));

    let base = set(&["a"]);
    let before = base.clone();
    let revealed = history.reveal(&dag, &base, RevealConfig::new(16));
    assert_eq!(base, before, "the user's base expansion is never mutated");
    assert_eq!(revealed.revealed, set(&["b", "r"]));
    assert_eq!(revealed.expanded, set(&["a", "b", "r"]));
    assert!(!revealed.capped);

    // The cap stops a long path instead of revealing all of it.
    let capped = history.reveal(&dag, &BTreeSet::new(), RevealConfig::new(1));
    assert_eq!(capped.revealed.len(), 1);
    assert!(capped.capped);

    // Leaving the focus drops the temporary reveal.
    history.focus_working_tree("main");
    let restored = history.reveal(&dag, &base, RevealConfig::new(16));
    assert_eq!(restored.expanded, base);
    assert!(restored.revealed.is_empty());
}

// ---------------------------------------------------------------------------
// 7. Listing failures stay local to the history panel
// ---------------------------------------------------------------------------

#[test]
fn a_listing_failure_does_not_take_away_focus_selection_or_collapsing() {
    let mut history = linear_history();
    history.set_listing(HistoryListing::Failed(
        "git log failed: no repository".into(),
    ));
    assert_eq!(
        history.listing(),
        &HistoryListing::Failed("git log failed: no repository".into())
    );

    // The last good timeline stays usable: the failure is local to the panel.
    assert!(history.focus_revision("main", "b"));
    assert_eq!(history.scope(), HistoryScope::Revision(commit("b")));
    history.toggle_collapsed();
    assert!(history.is_collapsed());
    assert_eq!(
        history.lens_request(&history.dag()),
        Some((commit("a"), commit("b")))
    );
}

// ---------------------------------------------------------------------------
// 8. AppView integration (headless)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod ui {
    use std::collections::BTreeMap;
    use std::fs;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    use deccy::record::{Kind, Record};
    use deccy::store::{self, Node};

    use super::{commit, edge, layer, row, set};
    use crate::actions::Action;
    use crate::diff_engine::DiffSide;
    use crate::history::{CacheStatus, ChangeKind, EdgeKey, RevisionId};
    use crate::history_view::{HistoryListing, HistoryScope};
    use crate::view::{AppView, Basis};

    static NEXT_STORE: AtomicUsize = AtomicUsize::new(0);

    struct Store {
        root: PathBuf,
    }

    impl Store {
        fn new(name: &str) -> Store {
            let unique = format!(
                "deccy-gui-history-ui-{name}-{}-{}-{}",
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
            Store { root }
        }

        fn path(&self) -> &std::path::Path {
            &self.root
        }

        fn write(&self, node: &Node) {
            store::write_node(&self.root, node).expect("write node");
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

    fn self_store(name: &str) -> Store {
        let store = Store::new(name);
        store.write(&decision(&id('k'), "Only node"));
        store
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

    #[gpui::test]
    fn startup_mounts_the_history_panel_and_lists_it_without_compare(
        cx: &mut gpui::TestAppContext,
    ) {
        history_init(cx);
        let store = self_store("startup");
        let (view, mut cx) = history_mount!(cx, store.path().to_path_buf());
        history_paint(&mut cx);

        let state = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                (
                    view.diff.is_none(),
                    view.compare_open(),
                    view.history().is_collapsed(),
                    view.model.is_some(),
                )
            })
        });
        assert!(state.0, "startup must not enter Compare");
        assert!(!state.1, "startup must not enter Compare");
        assert!(!state.2, "the history panel starts expanded");
        assert!(state.3, "the graph model loads independently of history");

        cx.run_until_parked();
        let listing = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| view.history().listing().clone())
        });
        assert!(
            matches!(listing, HistoryListing::Ready(_)),
            "history listing must begin without Compare (no VCS lists an empty history): {listing:?}"
        );

        let texts = painted_texts(&mut cx);
        assert!(
            any_contains(&texts, "history"),
            "the history panel must paint: {texts:?}"
        );
        assert!(
            any_contains(&texts, "working tree"),
            "the history panel must offer a working-tree entry: {texts:?}"
        );
    }

    /// JUDGE (Stage B): the approved plan says the history panel is *persistent*
    /// and collapsible. At startup only the status strip is mounted: the panel
    /// (and its collapse control) exists only once a revision focus has set
    /// `history_lens`, which in turn needs a branch that no startup UI selects.
    #[gpui::test]
    fn startup_mounts_the_persistent_history_panel_not_only_its_strip(
        cx: &mut gpui::TestAppContext,
    ) {
        history_init(cx);
        let store = self_store("persistent-panel");
        let (view, mut cx) = history_mount!(cx, store.path().to_path_buf());
        history_paint(&mut cx);

        let collapsed = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| view.history().is_collapsed())
        });
        assert!(!collapsed);
        assert!(
            painted_id_present(&mut cx, "history-panel"),
            "the persistent history panel must be mounted at startup, not replaced by a status strip"
        );
        assert!(
            painted_id_present(&mut cx, "history-collapse"),
            "the panel header's collapse control must be reachable without entering Compare"
        );
    }

    /// JUDGE (Stage B): the plan's default focus is the working tree, whose
    /// pseudo-change is `head -> working tree`. The pure core requests it, but
    /// `AppView::apply_history_focus` drops every working-tree request, so no
    /// uncommitted lens is ever shown and `history_lens` stays empty.
    #[gpui::test]
    fn working_tree_focus_computes_the_uncommitted_pseudo_change(
        cx: &mut gpui::TestAppContext,
    ) {
        history_init(cx);
        let store = self_store("working-tree-lens");
        let (view, mut cx) = history_mount!(cx, store.path().to_path_buf());
        history_paint(&mut cx);

        view.update(cx, |view, cx| {
            view.history_mut().set_listing(HistoryListing::Ready(vec![
                row("a", &[], "main"),
                row("b", &["a"], "main"),
            ]));
            view.select_history_branch("main", "b", cx);
        });
        let (focus, lens) = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                (
                    view.history().focus(),
                    view.history_lens.as_ref().map(|lens| lens.request.clone()),
                )
            })
        });
        assert_eq!(focus, RevisionId::WorkingTree, "the default focus is the working tree");
        let lens = lens.expect(
            "the working-tree focus must request head -> working tree (the uncommitted pseudo-change)",
        );
        assert_eq!(lens.to, DiffSide::WorkingTree);
    }

    /// JUDGE (Stage B): `can_mutate` exists but no mutating entry point reads it.
    /// Under a historical focus the action slot still starts a repin run.
    #[gpui::test]
    fn revision_scope_guards_mutating_actions_at_the_entry_point(
        cx: &mut gpui::TestAppContext,
    ) {
        history_init(cx);
        let store = self_store("mutation-guard");
        let (view, mut cx) = history_mount!(cx, store.path().to_path_buf());
        history_paint(&mut cx);

        view.update(cx, |view, cx| {
            view.history_mut().set_listing(HistoryListing::Ready(vec![
                row("a", &[], "main"),
                row("b", &["a"], "main"),
            ]));
            view.select_history_branch("main", "b", cx);
            view.focus_history_revision("main", "b", cx);
        });
        assert!(
            !view.read_with(cx, |view: &AppView, _| view.can_mutate()),
            "a revision scope is read-only"
        );

        view.update(cx, |view, cx| {
            view.deccy_bin = Some(PathBuf::from("/bin/true"));
            view.start_actions(vec![Action::Repin { id: "a".repeat(32) }], cx);
        });
        let running = view.read_with(cx, |view: &AppView, _| view.running.clone());
        assert!(
            running.is_none(),
            "a mutating action must be refused while the history lens shows a revision, got {running:?}"
        );
    }

    #[gpui::test]
    fn compare_keeps_its_own_sides_when_history_focus_moves(cx: &mut gpui::TestAppContext) {
        history_init(cx);
        let store = self_store("compare-separation");
        let (view, mut cx) = history_mount!(cx, store.path().to_path_buf());
        history_paint(&mut cx);

        view.update(cx, |view, cx| view.open_compare(cx));
        view.update(cx, |view, _| {
            let diff = view.diff.as_mut().expect("compare is open");
            diff.request.from = DiffSide::Revision("from-side".into());
            diff.request.to = DiffSide::Revision("to-side".into());
        });
        let compare_sides = |cx: &mut gpui::VisualTestContext| {
            cx.update(|_, app| {
                view.read_with(app, |view: &AppView, _| {
                    view.diff
                        .as_ref()
                        .map(|diff| (diff.request.from.clone(), diff.request.to.clone()))
                })
            })
        };
        let before = compare_sides(&mut cx);
        assert_eq!(
            before,
            Some((
                DiffSide::Revision("from-side".into()),
                DiffSide::Revision("to-side".into())
            ))
        );

        view.update(cx, |view, cx| {
            view.history_mut().set_listing(HistoryListing::Ready(vec![
                row("a", &[], "main"),
                row("b", &["a"], "main"),
            ]));
            view.select_history_branch("main", "b", cx);
            view.focus_history_revision("main", "b", cx);
        });
        assert_eq!(
            compare_sides(&mut cx),
            before,
            "moving history focus must not retarget Compare"
        );
        assert!(view.read_with(cx, |view: &AppView, _| view.compare_open()));

        view.update(cx, |view, cx| view.close_compare(cx));
        assert!(!view.read_with(cx, |view: &AppView, _| view.compare_open()));
        assert!(!view.read_with(cx, |view: &AppView, _| view.history().is_collapsed()));
    }

    #[gpui::test]
    fn history_focus_shows_a_revision_basis_without_compare_and_guards_mutations(
        cx: &mut gpui::TestAppContext,
    ) {
        history_init(cx);
        let store = self_store("history-basis");
        let (view, mut cx) = history_mount!(cx, store.path().to_path_buf());
        history_paint(&mut cx);

        view.update(cx, |view, cx| {
            view.history_mut().set_listing(HistoryListing::Ready(vec![
                row("a", &[], "main"),
                row("b", &["a"], "main"),
            ]));
            view.select_history_branch("main", "b", cx);
            view.focus_history_revision("main", "b", cx);
        });

        let historical = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                (
                    view.diff.is_some(),
                    view.basis(),
                    view.shows_working_tree(),
                    view.history().scope(),
                    view.can_mutate(),
                )
            })
        });
        assert!(!historical.0, "history focus is a lens, not Compare");
        assert_eq!(historical.1, Basis::Revision("b".into()));
        assert!(!historical.2);
        assert_eq!(historical.3, HistoryScope::Revision(commit("b")));
        assert!(
            !historical.4,
            "a historical scope withholds mutating actions"
        );

        view.update(cx, |view, cx| view.focus_history_working_tree(cx));
        let working = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                (view.diff.is_some(), view.basis(), view.can_mutate())
            })
        });
        assert!(!working.0);
        assert_eq!(working.1, Basis::WorkingTree);
        assert!(
            working.2,
            "returning to the working tree restores mutations"
        );
    }

    /// JUDGE (Stage B): the plan says the graph at the focus carries marks from
    /// the cached parent -> child layers and that a cached cursor move needs no
    /// recompute. Returning to a cached focus builds a fresh empty `DiffState`
    /// and starts no compute, so the overlay's marks disappear even though
    /// `HistoryView::lens_marks` still knows them.
    #[gpui::test]
    fn returning_to_a_cached_revision_restores_its_marks_without_recompute(
        cx: &mut gpui::TestAppContext,
    ) {
        history_init(cx);
        let store = self_store("cached-lens");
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
        });
        // Answer the a -> b compute directly, as the background task would.
        view.update(cx, |view, _| {
            let dag = view.history().dag();
            let request = view
                .history_mut()
                .request_for_focus(&dag)
                .expect("b needs its one compute");
            assert_eq!(
                view.history_mut()
                    .apply_answer(request, layer("a", "b", "x", ChangeKind::Changed, "d2")),
                CacheStatus::Inserted
            );
        });

        // Leave the focus and come back: the a -> b edge is cached now.
        view.update(cx, |view, cx| {
            view.focus_history_revision("main", "a", cx);
            view.focus_history_revision("main", "b", cx);
        });

        let marks = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                view.lens_diff()
                    .and_then(|lens| lens.result.as_ref())
                    .map(|result| result.marks.clone())
            })
        });
        assert_eq!(
            marks.as_ref().and_then(|marks| marks.get("x")),
            Some(&crate::diff_engine::Mark::Changed),
            "a cached focus must paint its cached layer's marks without a recompute: {marks:?}"
        );
    }

    fn answered_result(
        from: DiffSide,
        marks: &[(&str, crate::diff_engine::Mark)],
    ) -> crate::diff_engine::DiffResult {
        crate::diff_engine::DiffResult {
            from,
            to: DiffSide::WorkingTree,
            graph: deccy::diff::GraphDiff {
                added: Vec::new(),
                removed: Vec::new(),
                changed: Vec::new(),
                unchanged: 0,
                impact: deccy::diff::Impact {
                    stale: Vec::new(),
                    dangling: Vec::new(),
                    collisions: Vec::new(),
                    cycles: Vec::new(),
                    orphans: Vec::new(),
                },
            },
            from_snapshot: deccy::diff::Snapshot::default(),
            to_snapshot: deccy::diff::Snapshot::default(),
            marks: marks
                .iter()
                .map(|(id, mark)| (id.to_string(), *mark))
                .collect(),
        }
    }

    /// JUDGE (Stage B): working-tree content is generation-scoped. A store
    /// reload must invalidate an answered working-tree lens instead of keeping
    /// the pre-reload marks; `apply_load` refreshes Compare but never touches
    /// the history lens or `HistoryCache`'s working generation.
    #[gpui::test]
    fn a_store_reload_drops_the_working_tree_lens_answer(cx: &mut gpui::TestAppContext) {
        history_init(cx);
        let store = self_store("working-generation");
        let (view, mut cx) = history_mount!(cx, store.path().to_path_buf());
        history_paint(&mut cx);

        view.update(cx, |view, cx| {
            view.history_mut().set_listing(HistoryListing::Ready(vec![
                row("a", &[], "main"),
                row("b", &["a"], "main"),
            ]));
            view.select_history_branch("main", "b", cx);
            view.focus_history_working_tree(cx);
        });
        // Answer the working-tree lens directly and stop its in-flight compute.
        view.update(cx, |view, _| {
            view.history_lens_task = None;
            let lens = view.history_lens.as_mut().expect("working-tree lens");
            assert_eq!(lens.request.to, DiffSide::WorkingTree);
            lens.result = Some(std::rc::Rc::new(answered_result(
                lens.request.from.clone(),
                &[("x", crate::diff_engine::Mark::Changed)],
            )));
        });

        view.update(cx, |view, cx| view.reload(cx));
        cx.run_until_parked();
        let kept = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                view.history_lens
                    .as_ref()
                    .and_then(|lens| lens.result.as_ref())
                    .is_some_and(|result| result.marks.contains_key("x"))
            })
        });
        assert!(
            !kept,
            "a reload must invalidate the working-tree lens answer instead of painting pre-reload marks"
        );
    }

    #[gpui::test]
    fn history_auto_reveal_does_not_mutate_the_base_expansion(cx: &mut gpui::TestAppContext) {
        history_init(cx);
        let store = self_store("auto-reveal");
        let (view, mut cx) = history_mount!(cx, store.path().to_path_buf());
        history_paint(&mut cx);

        view.update(cx, |view, _| {
            view.history_mut().set_listing(HistoryListing::Ready(vec![
                row("r", &[], "main"),
                row("a", &["r"], "main"),
                row("b", &["a"], "main"),
            ]));
        });
        view.update(cx, |view, cx| {
            view.select_history_branch("main", "b", cx);
            view.focus_history_revision("main", "b", cx);
        });
        view.update(cx, |view, _| {
            let dag = view.history().dag();
            let request = view
                .history_mut()
                .request_for_focus(&dag)
                .expect("b needs compute");
            assert_eq!(
                view.history_mut()
                    .apply_answer(request, layer("a", "b", "x", ChangeKind::Changed, "d2")),
                CacheStatus::Inserted
            );
        });
        view.update(cx, |view, cx| view.apply_history_focus(cx));

        let (auto, base) = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                (
                    view.history_auto_expansion(),
                    view.expansion.expanded().clone(),
                )
            })
        });
        assert!(
            auto.is_superset(&set(&["a", "b", "r"])),
            "the changed revision's ancestor path is revealed: {auto:?}"
        );
        assert!(
            base.is_empty(),
            "the user's base expansion is untouched: {base:?}"
        );

        view.update(cx, |view, cx| view.focus_history_working_tree(cx));
        let auto_after = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| view.history_auto_expansion())
        });
        assert!(
            auto_after.is_empty(),
            "leaving the focus drops the temporary reveal: {auto_after:?}"
        );
    }

    #[gpui::test]
    fn returning_from_compare_and_conflict_shows_the_history_panel_again(
        cx: &mut gpui::TestAppContext,
    ) {
        history_init(cx);
        let store = self_store("mutual-presentation");
        let (view, mut cx) = history_mount!(cx, store.path().to_path_buf());
        history_paint(&mut cx);

        view.update(cx, |view, cx| view.open_compare(cx));
        assert!(view.read_with(cx, |view: &AppView, _| view.compare_open()));

        // Conflict mode takes over the left area from Compare.
        view.update(cx, |view, cx| view.toggle_conflicts(cx));
        let conflict = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                (view.conflict_view.open, view.compare_open())
            })
        });
        assert!(conflict.0);
        assert!(!conflict.1, "conflict mode closes Compare first");

        // Returning shows the persistent history panel again.
        view.update(cx, |view, cx| view.toggle_conflicts(cx));
        history_paint(&mut cx);
        let (conflict, compare, collapsed) = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                (
                    view.conflict_view.open,
                    view.compare_open(),
                    view.history().is_collapsed(),
                )
            })
        });
        assert!(!conflict);
        assert!(!compare);
        assert!(!collapsed, "the history panel is shown again by default");
        let texts = painted_texts(&mut cx);
        assert!(
            any_contains(&texts, "history"),
            "the history panel repaints after the other modes close: {texts:?}"
        );
    }

    // Silences an unused import warning in the RED build where the AppView API
    // above does not exist yet; the helper keeps the intended edge spelling.
    #[allow(dead_code)]
    fn _edge_spelling(parent: &str, child: &str) -> EdgeKey {
        edge(parent, child)
    }
}
