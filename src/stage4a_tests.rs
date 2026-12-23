//! RED contract tests for Stage 4A: the pure replay + accumulated-range model.
//!
//! These tests only touch pure data types (`std` + `crate::history`,
//! `crate::history_view::HistoryPath`, `crate::revisions`, `crate::diff_engine`,
//! `crate::model` and the `deccy` snapshot/record types). They do not spawn a
//! process, read the filesystem or touch a UI type.
//!
//! The production API this file encodes (see the plan and the Stage 4A review
//! contract):
//!
//! ```text
//! // src/replay.rs
//! pub struct BranchHead { branch, revision, current }
//! pub fn branch_heads(entries: &[HistoryEntry], refs: &[HistoryRef]) -> Vec<BranchHead>;
//! pub fn fork_base(dag: &HistoryDag, head: &str, other_heads: &[String]) -> String;
//! pub struct BranchTrack { branch, head, base, focus, positions, base_overridden }
//! impl BranchTrack {
//!     pub fn focus_index(&self) -> Option<usize>;
//!     pub fn range(&self) -> (DiffSide, DiffSide);
//!     pub fn set_focus(&mut self, revision: RevisionId) -> bool;
//!     pub fn step_focus(&mut self, delta: isize) -> bool;
//!     pub fn is_working_tree_focus(&self) -> bool;
//! }
//! pub struct ReplaySelection;
//! impl ReplaySelection {
//!     pub fn new() -> Self;
//!     pub fn from_listing(entries, refs, dag) -> Self;
//!     pub fn toggle_branch(&mut self, branch, heads, entries, refs, dag) -> bool;
//!     pub fn is_selected(&self, branch: &str) -> bool;
//!     pub fn primary(&self) -> Option<&str>;
//!     pub fn primary_track(&self) -> Option<&BranchTrack>;
//!     pub fn track(&self, branch: &str) -> Option<&BranchTrack>;
//!     pub fn track_mut(&mut self, branch: &str) -> Option<&mut BranchTrack>;
//!     pub fn merge_order(&self) -> Vec<&BranchTrack>;
//!     pub fn selected_branches(&self) -> Vec<&str>;
//!     pub fn set_focus(&mut self, branch: &str, revision: RevisionId) -> bool;
//!     pub fn step_primary_focus(&mut self, delta: isize) -> bool;
//!     pub fn set_base(&mut self, branch: &str, base: &str, dag: &HistoryDag) -> bool;
//!     pub fn reset_base(&mut self, branch: &str, other_heads: &[String], dag: &HistoryDag) -> bool;
//!     pub fn current_branch_label(entries: &[HistoryEntry], refs: &[HistoryRef]) -> Option<String>;
//! }
//! pub struct MarkProvenance { branch, from, to, mark }
//! pub struct AccumulatedView { marks, provenance, added, removed, changed, edge_marks,
//!                              changed_summaries, paths, display_side, removed_sides }
//! impl AccumulatedView {
//!     pub fn from_results(selection: &ReplaySelection, results: &BTreeMap<String, DiffResult>) -> AccumulatedView;
//! }
//! // src/model.rs
//! pub fn with_removed_snapshots(base: &Model, from: &[&deccy::diff::Snapshot]) -> Model;
//! ```
//!
//! `with_removed(base, from)` must stay and be equivalent to
//! `with_removed_snapshots(base, &[from])`.

use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

use crate::diff_engine::{from_snapshots, DiffResult, DiffSide, Mark};
use crate::history::{ChangeKind, HistoryDag, RevisionId};
use crate::history_view::HistoryPath;
use crate::model::{with_removed, with_removed_snapshots, Model};
use crate::replay::{
    branch_heads, fork_base, AccumulatedView, BranchHead, MarkProvenance, ReplaySelection,
};
use crate::revisions::{HistoryEntry, HistoryRef};
use deccy::diff::Snapshot;
use deccy::record::{Kind, Pin, Record};
use deccy::store::Node;

// ---------------------------------------------------------------------------
// Shared fixture builders
// ---------------------------------------------------------------------------

fn commit(id: &str) -> RevisionId {
    RevisionId::commit(id)
}

fn strings(items: &[&str]) -> Vec<String> {
    items.iter().map(|item| item.to_string()).collect()
}

fn string_set(items: &[&str]) -> BTreeSet<String> {
    items.iter().map(|item| item.to_string()).collect()
}

fn entry(revision: &str, description: &str, parents: &[&str], working_copy: bool) -> HistoryEntry {
    HistoryEntry {
        revision: revision.to_string(),
        description: description.to_string(),
        change_id: Some(format!("change-{revision}")),
        parents: strings(parents),
        working_copy,
    }
}

fn named_ref(name: &str, revision: &str, current: bool) -> HistoryRef {
    HistoryRef {
        name: name.to_string(),
        revision: revision.to_string(),
        current,
    }
}

/// A three-branch repository: main forks from root, feature forks from root and
/// hotfix forks from root. No branch shares an exclusive commit with another,
/// so every branch's fork base is `root` regardless of which sibling heads are
/// passed as `other_heads`.
fn selection_fixture() -> (Vec<HistoryEntry>, Vec<HistoryRef>, HistoryDag) {
    let mut dag = HistoryDag::new();
    dag.insert("root", &[]);
    dag.insert("a", &["root"]);
    dag.insert("m1", &["a"]);
    dag.insert("c", &["m1"]);
    dag.insert("f1", &["root"]);
    dag.insert("f2", &["f1"]);
    dag.insert("h1", &["root"]);

    let entries = vec![
        entry("c", "main tip", &["m1"], true),
        entry("f2", "feature tip", &["f1"], false),
        entry("h1", "hotfix tip", &["root"], false),
        entry("m1", "main one", &["a"], false),
        entry("f1", "feature one", &["root"], false),
        entry("a", "base commit", &["root"], false),
        entry("root", "root commit", &[], false),
    ];
    let refs = vec![
        named_ref("main", "c", true),
        named_ref("feature", "f2", false),
        named_ref("hotfix", "h1", false),
    ];
    (entries, refs, dag)
}

/// A deterministic valid deccy node id (32 reverse-hex characters). All ids
/// share a long prefix on purpose so abbreviation tests have to recompute
/// shortest-unique prefixes rather than reuse 8-character prefixes.
fn node_id(n: u32) -> String {
    let alphabet = *b"zyxwvutsrqponmlk";
    let mut bytes = [b'z'; 32];
    let mut value = n;
    for index in (28..32).rev() {
        bytes[index] = alphabet[(value & 0x0f) as usize];
        value >>= 4;
    }
    String::from_utf8(bytes.to_vec()).expect("node id is ascii")
}

fn claim_hash() -> String {
    "a".repeat(64)
}

fn pin_at() -> String {
    "b".repeat(64)
}

fn decision_node(id: &str, title: &str, claim_paths: &[&str], rationale: Option<&str>) -> Node {
    let claims = claim_paths
        .iter()
        .map(|path| (path.to_string(), claim_hash()))
        .collect::<BTreeMap<_, _>>();
    let record = Record::new(
        claims,
        id.to_string(),
        Kind::Decision,
        "text",
        rationale.map(str::to_string),
        title,
        Vec::new(),
        Vec::new(),
    )
    .unwrap_or_else(|error| panic!("invalid decision record {id}: {error}"));
    Node {
        record,
        rationale: rationale.map(|path| format!("prose for {path}").into_bytes()),
    }
}

fn connector_node(id: &str, title: &str, head: &[&str], tail: &[&str]) -> Node {
    let make_pins = |targets: &[&str]| {
        let mut sorted = targets.to_vec();
        sorted.sort_unstable();
        sorted
            .into_iter()
            .map(|target| Pin::new(target.to_string(), pin_at()))
            .collect::<Vec<_>>()
    };
    let record = Record::new(
        BTreeMap::new(),
        id.to_string(),
        Kind::Connector,
        "non-contradiction",
        None,
        title,
        make_pins(head),
        make_pins(tail),
    )
    .unwrap_or_else(|error| panic!("invalid connector record {id}: {error}"));
    Node {
        record,
        rationale: None,
    }
}

fn snapshot(nodes: Vec<Node>) -> Snapshot {
    let mut snapshot = Snapshot::new();
    for node in nodes {
        snapshot
            .insert(node)
            .expect("snapshot insert must accept a valid node");
    }
    snapshot
}

// ---------------------------------------------------------------------------
// 1. branch_heads
// ---------------------------------------------------------------------------

#[test]
fn branch_heads_lists_real_refs_first_preserves_current_and_falls_back_for_unrefed_branches() {
    // Newest-first listing: main ref at c3 (current), feature ref at f2, and an
    // un-ref'd commit u1 whose row history_rows names "detached".
    let entries = vec![
        entry("c3", "main tip", &["c2"], true),
        entry("f2", "feature tip", &["c1"], false),
        entry("u1", "unreferenced branch tip", &["c1"], false),
        entry("c2", "main parent", &["c1"], false),
        entry("c1", "shared root", &[], false),
    ];
    let refs = vec![
        named_ref("main", "c3", true),
        named_ref("feature", "f2", false),
    ];

    let heads = branch_heads(&entries, &refs);
    assert_eq!(
        heads,
        vec![
            BranchHead {
                branch: "main".to_string(),
                revision: "c3".to_string(),
                current: true,
            },
            BranchHead {
                branch: "feature".to_string(),
                revision: "f2".to_string(),
                current: false,
            },
            BranchHead {
                branch: "detached".to_string(),
                revision: "u1".to_string(),
                current: false,
            },
        ],
        "real refs come first in ref order, then one synthetic head per un-ref'd branch"
    );
}

// ---------------------------------------------------------------------------
// 2. fork_base
// ---------------------------------------------------------------------------

#[test]
fn fork_base_linear_history_falls_back_to_root_and_respects_ancestor_heads() {
    let mut dag = HistoryDag::new();
    dag.insert("r", &[]);
    dag.insert("a", &["r"]);
    dag.insert("b", &["a"]);
    dag.insert("c", &["b"]);

    assert_eq!(
        fork_base(&dag, "c", &[]),
        "r",
        "a lone branch's fork base is its oldest/root commit"
    );
    assert_eq!(
        fork_base(&dag, "c", &strings(&["a"])),
        "a",
        "the first branch-exclusive commit is b, whose parent is a"
    );
    assert_eq!(
        fork_base(&dag, "c", &strings(&["b"])),
        "b",
        "the first branch-exclusive commit is c, whose parent is b"
    );
    assert_eq!(
        fork_base(&dag, "b", &strings(&["c"])),
        "r",
        "when the whole path is reachable from the other head, fall back to the root"
    );
}

#[test]
fn fork_base_two_branch_dag_is_the_common_ancestor_before_exclusive_commits() {
    let mut dag = HistoryDag::new();
    dag.insert("r", &[]);
    dag.insert("a", &["r"]);
    dag.insert("main1", &["a"]);
    dag.insert("main2", &["main1"]);
    dag.insert("side1", &["a"]);
    dag.insert("side2", &["side1"]);

    assert_eq!(
        fork_base(&dag, "main2", &strings(&["side2"])),
        "a",
        "main's exclusive commits start at main1, so the fork base is its parent a"
    );
    assert_eq!(
        fork_base(&dag, "side2", &strings(&["main2"])),
        "a",
        "side's exclusive commits start at side1, so the fork base is its parent a"
    );
}

#[test]
fn fork_base_merge_dag_follows_the_first_parent_and_ignores_the_side_parent() {
    let mut dag = HistoryDag::new();
    dag.insert("r", &[]);
    dag.insert("a", &["r"]);
    dag.insert("main1", &["a"]);
    dag.insert("main2", &["main1"]);
    dag.insert("side1", &["a"]);
    dag.insert("side2", &["side1"]);
    dag.insert("merge", &["main2", "side2"]);

    // merge's first-parent path is merge -> main2 -> main1 -> a -> r. The side
    // parent side2 must not be spliced into that path.
    assert_eq!(
        fork_base(&dag, "merge", &strings(&["side2"])),
        "a",
        "first-parent path main1 is the first exclusive commit; its parent is a"
    );
    assert_eq!(
        fork_base(&dag, "merge", &strings(&["main2"])),
        "main2",
        "the only exclusive commit on the first-parent path is merge itself"
    );
}

#[test]
fn fork_base_root_or_undescribed_head_returns_the_head_itself_when_there_is_no_parent() {
    let mut dag = HistoryDag::new();
    dag.insert("r", &[]);
    dag.insert("a", &["r"]);

    assert_eq!(
        fork_base(&dag, "r", &strings(&["a"])),
        "r",
        "a root commit with no parent is its own base"
    );
    assert_eq!(
        fork_base(&dag, "missing", &strings(&["a"])),
        "missing",
        "a head the DAG does not describe falls back to itself"
    );
    assert_eq!(
        fork_base(&dag, "missing", &[]),
        "missing",
        "a head with no described path is its own base"
    );
}

// ---------------------------------------------------------------------------
// 3. ReplaySelection / BranchTrack
// ---------------------------------------------------------------------------

#[test]
fn new_selection_is_empty() {
    let selection = ReplaySelection::new();
    assert_eq!(selection.primary(), None);
    assert!(selection.primary_track().is_none());
    assert!(selection.selected_branches().is_empty());
    assert!(selection.merge_order().is_empty());
    assert!(!selection.is_selected("main"));
    assert!(selection.track("main").is_none());
}

#[test]
fn current_branch_label_prefers_the_current_ref_then_falls_back_to_the_first_row() {
    let (entries, refs, _dag) = selection_fixture();
    assert_eq!(
        ReplaySelection::current_branch_label(&entries, &refs),
        Some("main".to_string()),
        "the current ref names the default branch"
    );

    let working_entries = vec![entry("w1", "working copy", &[], true)];
    assert_eq!(
        ReplaySelection::current_branch_label(&working_entries, &[]),
        Some("working tree".to_string()),
        "without a current ref, the first row's branch label is used"
    );
    assert_eq!(
        ReplaySelection::current_branch_label(&[], &[]),
        None,
        "no rows and no refs means no default branch"
    );
}

#[test]
fn from_listing_selects_the_current_branch_with_full_base_to_focus_positions() {
    let (entries, refs, dag) = selection_fixture();
    let selection = ReplaySelection::from_listing(&entries, &refs, &dag);

    assert_eq!(selection.primary(), Some("main"));
    assert_eq!(selection.selected_branches(), vec!["main"]);
    assert!(selection.is_selected("main"));
    assert!(!selection.is_selected("feature"));
    assert!(!selection.is_selected("hotfix"));
    assert_eq!(
        selection
            .merge_order()
            .iter()
            .map(|track| track.branch.as_str())
            .collect::<Vec<_>>(),
        vec!["main"]
    );

    let track = selection.primary_track().expect("primary track exists");
    assert_eq!(track.branch, "main");
    assert_eq!(track.head, "c");
    assert_eq!(track.base, "root");
    assert_eq!(track.focus, RevisionId::WorkingTree);
    assert_eq!(
        track.positions,
        vec![
            commit("root"),
            commit("a"),
            commit("m1"),
            commit("c"),
            RevisionId::WorkingTree,
        ],
        "positions include the base commit first, head last, and WorkingTree after the head"
    );
    assert!(!track.base_overridden);
    assert_eq!(track.focus_index(), Some(4));
    assert!(track.is_working_tree_focus());
    assert_eq!(
        track.range(),
        (
            DiffSide::Revision("root".to_string()),
            DiffSide::WorkingTree
        )
    );
}

#[test]
fn from_listing_without_a_current_ref_falls_back_to_the_first_head_or_row() {
    let mut dag = HistoryDag::new();
    dag.insert("root", &[]);
    dag.insert("w1", &["root"]);
    let entries = vec![entry("w1", "working copy", &["root"], true)];
    let refs: Vec<HistoryRef> = Vec::new();

    let selection = ReplaySelection::from_listing(&entries, &refs, &dag);
    assert_eq!(selection.primary(), Some("working tree"));
    assert_eq!(selection.selected_branches(), vec!["working tree"]);
    let track = selection.primary_track().expect("primary track exists");
    assert_eq!(track.branch, "working tree");
    assert_eq!(track.head, "w1");
    assert_eq!(track.base, "root");
    assert_eq!(track.focus, RevisionId::WorkingTree);
    assert_eq!(
        track.positions,
        vec![commit("root"), commit("w1"), RevisionId::WorkingTree]
    );
}

#[test]
fn toggle_branch_adds_last_selected_as_primary_and_deselecting_promotes_another_track() {
    let (entries, refs, dag) = selection_fixture();
    let heads = branch_heads(&entries, &refs);
    let mut selection = ReplaySelection::from_listing(&entries, &refs, &dag);

    assert!(
        !selection.toggle_branch("missing", &heads, &entries, &refs, &dag),
        "an unknown branch cannot be toggled"
    );

    // Add the non-current feature branch: it becomes primary (last selected)
    // with its own head focus and no WorkingTree position.
    assert!(selection.toggle_branch("feature", &heads, &entries, &refs, &dag));
    assert_eq!(selection.primary(), Some("feature"));
    assert_eq!(selection.selected_branches(), vec!["main", "feature"]);
    let feature = selection.track("feature").expect("feature track exists");
    assert_eq!(feature.head, "f2");
    assert_eq!(feature.base, "root");
    assert_eq!(feature.focus, commit("f2"));
    assert_eq!(
        feature.positions,
        vec![commit("root"), commit("f1"), commit("f2")],
        "a non-current branch has no WorkingTree pseudo-position"
    );
    assert_eq!(feature.focus_index(), Some(2));
    assert!(!feature.is_working_tree_focus());
    assert_eq!(
        feature.range(),
        (
            DiffSide::Revision("root".to_string()),
            DiffSide::Revision("f2".to_string())
        )
    );

    let order: Vec<&str> = selection
        .merge_order()
        .iter()
        .map(|track| track.branch.as_str())
        .collect();
    assert_eq!(
        order,
        vec!["main", "feature"],
        "merge order is selection order with the primary last"
    );
    assert_eq!(order.last().copied(), selection.primary());

    // Selecting a third branch makes it primary and puts it last in merge order.
    assert!(selection.toggle_branch("hotfix", &heads, &entries, &refs, &dag));
    assert_eq!(selection.primary(), Some("hotfix"));
    assert_eq!(
        selection.selected_branches(),
        vec!["main", "feature", "hotfix"]
    );
    let order: Vec<&str> = selection
        .merge_order()
        .iter()
        .map(|track| track.branch.as_str())
        .collect();
    assert_eq!(order, vec!["main", "feature", "hotfix"]);
    assert_eq!(order.last().copied(), selection.primary());

    // Deselecting the primary promotes another selected branch.
    assert!(selection.toggle_branch("hotfix", &heads, &entries, &refs, &dag));
    assert_eq!(selection.primary(), Some("feature"));
    assert_eq!(selection.selected_branches(), vec!["main", "feature"]);
    assert!(!selection.is_selected("hotfix"));

    // Deselecting a non-primary track leaves the primary unchanged.
    assert!(selection.toggle_branch("main", &heads, &entries, &refs, &dag));
    assert_eq!(selection.primary(), Some("feature"));
    assert_eq!(selection.selected_branches(), vec!["feature"]);

    // Re-adding the current branch gives it WorkingTree focus and makes it primary.
    assert!(selection.toggle_branch("main", &heads, &entries, &refs, &dag));
    assert_eq!(selection.primary(), Some("main"));
    assert_eq!(selection.selected_branches(), vec!["feature", "main"]);
    let main = selection.track("main").expect("main track exists");
    assert_eq!(main.focus, RevisionId::WorkingTree);
    assert_eq!(
        main.positions,
        vec![
            commit("root"),
            commit("a"),
            commit("m1"),
            commit("c"),
            RevisionId::WorkingTree,
        ]
    );
    let order: Vec<&str> = selection
        .merge_order()
        .iter()
        .map(|track| track.branch.as_str())
        .collect();
    assert_eq!(order, vec!["feature", "main"]);
    assert_eq!(order.last().copied(), selection.primary());

    // Removing the last selected branch leaves no primary.
    assert!(selection.toggle_branch("feature", &heads, &entries, &refs, &dag));
    assert!(selection.toggle_branch("main", &heads, &entries, &refs, &dag));
    assert_eq!(selection.primary(), None);
    assert!(selection.primary_track().is_none());
    assert!(selection.selected_branches().is_empty());
    assert!(selection.merge_order().is_empty());
}

#[test]
fn set_focus_and_step_focus_stay_inside_positions_and_clamp_including_working_tree() {
    let (entries, refs, dag) = selection_fixture();
    let heads = branch_heads(&entries, &refs);
    let mut selection = ReplaySelection::from_listing(&entries, &refs, &dag);

    // Main positions: [root, a, m1, c, WorkingTree].
    assert!(selection.set_focus("main", commit("m1")));
    assert_eq!(selection.track("main").unwrap().focus, commit("m1"));
    assert_eq!(selection.track("main").unwrap().focus_index(), Some(2));
    assert!(!selection.track("main").unwrap().is_working_tree_focus());
    assert_eq!(
        selection.track("main").unwrap().range(),
        (
            DiffSide::Revision("root".to_string()),
            DiffSide::Revision("m1".to_string())
        )
    );

    assert!(
        !selection.set_focus("main", commit("not-in-path")),
        "a revision not in the track positions is refused"
    );
    assert_eq!(
        selection.track("main").unwrap().focus,
        commit("m1"),
        "a refused focus change leaves the focus alone"
    );

    // The WorkingTree pseudo-position is a real member for the current branch.
    assert!(selection.set_focus("main", RevisionId::WorkingTree));
    assert!(selection.track("main").unwrap().is_working_tree_focus());
    assert_eq!(selection.track("main").unwrap().focus_index(), Some(4));
    assert_eq!(
        selection.track("main").unwrap().range(),
        (
            DiffSide::Revision("root".to_string()),
            DiffSide::WorkingTree
        )
    );

    // A non-current branch has no WorkingTree position.
    assert!(selection.toggle_branch("feature", &heads, &entries, &refs, &dag));
    assert!(!selection.set_focus("feature", RevisionId::WorkingTree));
    assert_eq!(selection.track("feature").unwrap().focus, commit("f2"));

    // Focus stepping is per-branch and clamped at both ends.
    assert!(selection.set_focus("feature", commit("f1")));
    assert!(
        selection.step_primary_focus(1),
        "feature is primary, so stepping moves its focus to f2"
    );
    assert_eq!(selection.track("feature").unwrap().focus, commit("f2"));
    assert!(
        !selection.step_primary_focus(1),
        "already at the head end: no movement"
    );
    assert_eq!(selection.track("feature").unwrap().focus, commit("f2"));
    assert!(selection.step_primary_focus(-5));
    assert_eq!(
        selection.track("feature").unwrap().focus,
        commit("root"),
        "large negative deltas clamp at the base end"
    );
    assert!(!selection.step_primary_focus(-1));

    // Moving the non-primary main track through track_mut does not touch feature.
    let main = selection.track_mut("main").expect("main track exists");
    assert_eq!(main.focus, RevisionId::WorkingTree);
    assert!(main.step_focus(-1));
    assert_eq!(main.focus, commit("c"));
    assert!(main.step_focus(1));
    assert_eq!(main.focus, RevisionId::WorkingTree);
    assert!(!main.step_focus(1), "clamped at the WorkingTree end");
    assert_eq!(selection.track("feature").unwrap().focus, commit("root"));
}

#[test]
fn set_base_overrides_positions_and_reset_base_restores_the_fork_base() {
    let (entries, refs, dag) = selection_fixture();
    let mut selection = ReplaySelection::from_listing(&entries, &refs, &dag);

    // Focus at WorkingTree survives a base override because it stays a member.
    assert!(selection.set_base("main", "a", &dag));
    {
        let main = selection.track("main").expect("main track exists");
        assert_eq!(main.base, "a");
        assert!(main.base_overridden);
        assert_eq!(
            main.positions,
            vec![
                commit("a"),
                commit("m1"),
                commit("c"),
                RevisionId::WorkingTree
            ]
        );
        assert_eq!(main.focus, RevisionId::WorkingTree);
        assert_eq!(main.focus_index(), Some(3));
        assert_eq!(
            main.range(),
            (DiffSide::Revision("a".to_string()), DiffSide::WorkingTree)
        );
    }

    let before_invalid = selection.track("main").unwrap().clone();
    assert!(!selection.set_base("main", "not-a-commit", &dag));
    assert!(!selection.set_base("missing-branch", "root", &dag));
    assert_eq!(
        selection.track("main").unwrap(),
        &before_invalid,
        "invalid base changes leave the track untouched"
    );

    // Override again to a narrower range: an existing focus that is still a
    // member is preserved.
    assert!(selection.set_focus("main", commit("m1")));
    assert!(selection.set_base("main", "m1", &dag));
    {
        let main = selection.track("main").expect("main track exists");
        assert_eq!(main.base, "m1");
        assert!(main.base_overridden);
        assert_eq!(
            main.positions,
            vec![commit("m1"), commit("c"), RevisionId::WorkingTree]
        );
        assert_eq!(main.focus, commit("m1"));
        assert_eq!(main.focus_index(), Some(0));
    }

    // Resetting uses the fork base against the other branch heads and keeps a
    // still-valid focus.
    let other_heads = strings(&["f2", "h1"]);
    assert!(selection.reset_base("main", &other_heads, &dag));
    {
        let main = selection.track("main").expect("main track exists");
        assert_eq!(main.base, "root");
        assert!(!main.base_overridden);
        assert_eq!(
            main.positions,
            vec![
                commit("root"),
                commit("a"),
                commit("m1"),
                commit("c"),
                RevisionId::WorkingTree,
            ]
        );
        assert_eq!(main.focus, commit("m1"));
        assert_eq!(main.focus_index(), Some(2));
        assert_eq!(
            main.range(),
            (
                DiffSide::Revision("root".to_string()),
                DiffSide::Revision("m1".to_string())
            )
        );
    }
    assert!(!selection.reset_base("missing-branch", &other_heads, &dag));
}

// ---------------------------------------------------------------------------
// 4. AccumulatedView::from_results
// ---------------------------------------------------------------------------

/// Branch snapshots and results for a two-branch accumulated diff:
///
/// - main (base overridden to `a`, focus WorkingTree)
/// - feature (base `root`, focus f2, primary/last in merge order)
///
/// The marks deliberately overlap with different facts per branch so
/// last-wins-per-node (primary last) and priority Removed > Added > Changed
/// (edge marks) are distinguishable.
fn accumulated_fixture() -> (
    ReplaySelection,
    BTreeMap<String, DiffResult>,
    BTreeMap<String, String>,
) {
    let (entries, refs, dag) = selection_fixture();
    let heads = branch_heads(&entries, &refs);

    let mut ids = BTreeMap::new();
    let mut id = |name: &str, n: u32| {
        ids.insert(name.to_string(), node_id(n));
    };
    id("d1", 10);
    id("d2", 11);
    id("shared", 12);
    id("main_added", 13);
    id("feat_added", 14);
    id("main_removed", 15);
    id("both_conflict", 16);
    id("change_removed", 17);
    id("feat_changed", 18);
    id("main_changed", 19);
    id("conn_node_win", 20);
    id("conn_add_prio", 21);
    id("conn_only_changed", 22);
    id("conn_removed_only", 23);
    let id = |name: &str| ids[name].as_str();

    let from_main = snapshot(vec![
        decision_node(id("d1"), "dec 1", &[], None),
        decision_node(id("d2"), "dec 2", &[], None),
        decision_node(id("shared"), "shared base", &[], None),
        decision_node(
            id("main_removed"),
            "removed on main",
            &["src/main_rem.rs"],
            Some("rationale/main_rem.md"),
        ),
        decision_node(id("both_conflict"), "conflict base", &[], None),
        decision_node(id("change_removed"), "change base", &[], None),
        decision_node(id("main_changed"), "main changed base", &[], None),
        connector_node(id("conn_node_win"), "node win base", &[id("d1")], &[]),
        connector_node(id("conn_add_prio"), "conn add base", &[id("d2")], &[]),
        connector_node(
            id("conn_only_changed"),
            "only changed base",
            &[id("d1")],
            &[id("d2")],
        ),
        connector_node(id("conn_removed_only"), "removed only", &[id("d1")], &[]),
    ]);
    let to_main = snapshot(vec![
        decision_node(id("d1"), "dec 1", &[], None),
        decision_node(id("d2"), "dec 2", &[], None),
        decision_node(id("shared"), "shared main to", &["src/shared.rs"], None),
        decision_node(
            id("main_added"),
            "added on main",
            &["rationale/main_add.md"],
            Some("rationale/main_add.md"),
        ),
        decision_node(id("change_removed"), "change main to", &[], None),
        decision_node(id("main_changed"), "main changed to", &[], None),
        connector_node(id("conn_add_prio"), "conn add main", &[id("d2")], &[]),
        connector_node(
            id("conn_only_changed"),
            "only changed main",
            &[id("d1")],
            &[id("d2")],
        ),
    ]);

    let from_feature = snapshot(vec![
        decision_node(id("d1"), "dec 1", &[], None),
        decision_node(id("d2"), "dec 2", &[], None),
        decision_node(id("shared"), "shared base", &[], None),
        decision_node(id("change_removed"), "change base", &[], None),
        decision_node(id("feat_changed"), "feature changed base", &[], None),
        connector_node(id("conn_node_win"), "node win base", &[id("d1")], &[]),
    ]);
    let to_feature = snapshot(vec![
        decision_node(id("d1"), "dec 1", &[], None),
        decision_node(id("d2"), "dec 2", &[], None),
        decision_node(id("shared"), "shared feature to", &["src/shared.rs"], None),
        decision_node(
            id("feat_added"),
            "added on feature",
            &["src/feat_add.rs"],
            None,
        ),
        decision_node(id("both_conflict"), "conflict feature", &[], None),
        decision_node(
            id("feat_changed"),
            "feature changed to",
            &["src/feat_change.rs"],
            Some("rationale/feat.md"),
        ),
        connector_node(id("conn_node_win"), "node win feature", &[id("d1")], &[]),
        connector_node(id("conn_add_prio"), "conn add feature", &[id("d2")], &[]),
    ]);

    let main_result = from_snapshots(
        DiffSide::Revision("a".to_string()),
        DiffSide::WorkingTree,
        &from_main,
        &to_main,
    );
    let feature_result = from_snapshots(
        DiffSide::Revision("root".to_string()),
        DiffSide::Revision("f2".to_string()),
        &from_feature,
        &to_feature,
    );

    let mut results = BTreeMap::new();
    results.insert("main".to_string(), main_result);
    results.insert("feature".to_string(), feature_result);

    let mut selection = ReplaySelection::from_listing(&entries, &refs, &dag);
    assert!(selection.toggle_branch("feature", &heads, &entries, &refs, &dag));
    assert!(selection.set_base("main", "a", &dag));
    assert_eq!(selection.primary(), Some("feature"));

    (selection, results, ids)
}

fn path_key(path: &HistoryPath) -> (String, String, String) {
    let kind = match path.kind {
        ChangeKind::Added => "Added",
        ChangeKind::Removed => "Removed",
        ChangeKind::Changed => "Changed",
    };
    (path.node.clone(), path.path.clone(), kind.to_string())
}

#[test]
fn accumulated_view_merges_marks_provenance_edges_paths_and_side_metadata() {
    let (selection, results, ids) = accumulated_fixture();
    let view = AccumulatedView::from_results(&selection, &results);
    let id = |name: &str| ids[name].clone();

    let main_from = DiffSide::Revision("a".to_string());
    let main_to = DiffSide::WorkingTree;
    let feat_from = DiffSide::Revision("root".to_string());
    let feat_to = DiffSide::Revision("f2".to_string());

    // Node marks: union of branch results, last branch wins per node
    // (feature is primary and last in selection order).
    let expected_marks = BTreeMap::from([
        (id("shared"), Mark::Changed),
        (id("main_added"), Mark::Added),
        (id("feat_added"), Mark::Added),
        (id("main_removed"), Mark::Removed),
        (id("both_conflict"), Mark::Added),
        (id("change_removed"), Mark::Removed),
        (id("feat_changed"), Mark::Changed),
        (id("main_changed"), Mark::Changed),
        (id("conn_node_win"), Mark::Changed),
        (id("conn_add_prio"), Mark::Added),
        (id("conn_only_changed"), Mark::Changed),
        (id("conn_removed_only"), Mark::Removed),
    ]);
    assert_eq!(view.marks, expected_marks, "final node marks");
    assert!(
        !view.marks.contains_key(&id("d1")) && !view.marks.contains_key(&id("d2")),
        "unchanged nodes carry no mark"
    );

    assert_eq!(
        view.added,
        string_set(&[
            id("main_added").as_str(),
            id("feat_added").as_str(),
            id("both_conflict").as_str(),
            id("conn_add_prio").as_str(),
        ]),
        "added is derived from final marks"
    );
    assert_eq!(
        view.removed,
        string_set(&[
            id("main_removed").as_str(),
            id("change_removed").as_str(),
            id("conn_removed_only").as_str(),
        ]),
        "removed is derived from final marks"
    );
    assert_eq!(
        view.changed,
        string_set(&[
            id("shared").as_str(),
            id("feat_changed").as_str(),
            id("main_changed").as_str(),
            id("conn_node_win").as_str(),
            id("conn_only_changed").as_str(),
        ]),
        "changed is derived from final marks"
    );

    let main_prov = |mark: Mark| MarkProvenance {
        branch: "main".to_string(),
        from: main_from.clone(),
        to: main_to.clone(),
        mark,
    };
    let feat_prov = |mark: Mark| MarkProvenance {
        branch: "feature".to_string(),
        from: feat_from.clone(),
        to: feat_to.clone(),
        mark,
    };
    let expected_provenance = BTreeMap::from([
        (id("shared"), feat_prov(Mark::Changed)),
        (id("main_added"), main_prov(Mark::Added)),
        (id("feat_added"), feat_prov(Mark::Added)),
        (id("main_removed"), main_prov(Mark::Removed)),
        (
            id("both_conflict"),
            feat_prov(Mark::Added),
            // main removed it, feature (primary, last) added it
        ),
        (
            id("change_removed"),
            feat_prov(Mark::Removed),
            // main changed it, feature (primary, last) removed it
        ),
        (id("feat_changed"), feat_prov(Mark::Changed)),
        (id("main_changed"), main_prov(Mark::Changed)),
        (
            id("conn_node_win"),
            feat_prov(Mark::Changed),
            // main removed it, feature (primary, last) changed it
        ),
        (id("conn_add_prio"), feat_prov(Mark::Added)),
        (id("conn_only_changed"), main_prov(Mark::Changed)),
        (id("conn_removed_only"), main_prov(Mark::Removed)),
    ]);
    assert_eq!(
        view.provenance, expected_provenance,
        "provenance is last-wins per node and carries the winning branch's sides"
    );

    // Edge marks merge across branches with priority Removed > Added > Changed.
    let expected_edges = BTreeMap::from([
        (
            (id("conn_node_win"), id("d1")),
            Mark::Removed, // feature changed it, main removed it -> Removed wins
        ),
        (
            (id("conn_add_prio"), id("d2")),
            Mark::Added, // main changed it, feature added it -> Added wins
        ),
        ((id("conn_only_changed"), id("d1")), Mark::Changed),
        ((id("d2"), id("conn_only_changed")), Mark::Changed),
        ((id("conn_removed_only"), id("d1")), Mark::Removed),
    ]);
    assert_eq!(
        view.edge_marks, expected_edges,
        "edge marks combine per edge with Removed > Added > Changed"
    );

    assert_eq!(
        view.display_side,
        DiffSide::Revision("f2".to_string()),
        "display_side is the primary track's focus side"
    );
    assert_eq!(
        view.removed_sides,
        vec![
            DiffSide::Revision("root".to_string()),
            DiffSide::Revision("a".to_string()),
        ],
        "removed_sides is unique per contributing track, primary first"
    );

    let expected_paths = BTreeSet::from([
        (
            id("main_added"),
            "rationale/main_add.md".to_string(),
            "Added".to_string(),
        ),
        (
            id("feat_added"),
            "src/feat_add.rs".to_string(),
            "Added".to_string(),
        ),
        (
            id("main_removed"),
            "src/main_rem.rs".to_string(),
            "Removed".to_string(),
        ),
        (
            id("main_removed"),
            "rationale/main_rem.md".to_string(),
            "Removed".to_string(),
        ),
        (
            id("shared"),
            "src/shared.rs".to_string(),
            "Changed".to_string(),
        ),
        (
            id("feat_changed"),
            "src/feat_change.rs".to_string(),
            "Changed".to_string(),
        ),
        (
            id("feat_changed"),
            "rationale/feat.md".to_string(),
            "Changed".to_string(),
        ),
    ]);
    let actual_paths: BTreeSet<(String, String, String)> =
        view.paths.iter().map(path_key).collect();
    assert_eq!(
        view.paths.len(),
        expected_paths.len(),
        "paths must be deduplicated: {:?}",
        view.paths
    );
    assert_eq!(
        actual_paths, expected_paths,
        "paths cover claims/rationale pointers of marked nodes"
    );
}

#[test]
fn accumulated_view_dedupes_removed_sides_when_branches_share_a_base() {
    let (entries, refs, dag) = selection_fixture();
    let heads = branch_heads(&entries, &refs);
    let mut selection = ReplaySelection::from_listing(&entries, &refs, &dag);
    assert!(selection.toggle_branch("feature", &heads, &entries, &refs, &dag));

    let gone = node_id(40);
    let from = snapshot(vec![decision_node(&gone, "gone", &[], None)]);
    let to = Snapshot::new();
    let mut results = BTreeMap::new();
    results.insert(
        "main".to_string(),
        from_snapshots(
            DiffSide::Revision("root".to_string()),
            DiffSide::WorkingTree,
            &from,
            &to,
        ),
    );
    results.insert(
        "feature".to_string(),
        from_snapshots(
            DiffSide::Revision("root".to_string()),
            DiffSide::Revision("f2".to_string()),
            &from,
            &to,
        ),
    );

    let view = AccumulatedView::from_results(&selection, &results);
    assert_eq!(
        view.removed_sides,
        vec![DiffSide::Revision("root".to_string())],
        "two tracks with the same base side contribute it once"
    );
    assert_eq!(view.removed, string_set(&[gone.as_str()]));
}

#[test]
fn accumulated_view_single_selected_branch_equals_its_full_base_to_focus_result() {
    let (entries, refs, dag) = selection_fixture();
    let selection = ReplaySelection::from_listing(&entries, &refs, &dag);

    let main_added = node_id(50);
    let main_removed = node_id(51);
    let shared = node_id(52);
    let from = snapshot(vec![
        decision_node(&main_removed, "removed", &["src/removed.rs"], None),
        decision_node(&shared, "shared base", &[], None),
    ]);
    let to = snapshot(vec![
        decision_node(
            &main_added,
            "added",
            &["rationale/added.md"],
            Some("rationale/added.md"),
        ),
        decision_node(&shared, "shared to", &["src/shared.rs"], None),
    ]);
    let result = from_snapshots(
        DiffSide::Revision("root".to_string()),
        DiffSide::WorkingTree,
        &from,
        &to,
    );
    let mut results = BTreeMap::new();
    results.insert("main".to_string(), result.clone());

    let view = AccumulatedView::from_results(&selection, &results);
    assert_eq!(
        view.marks, result.marks,
        "a single selected branch's accumulated view is its full base->focus range, not a single parent edge"
    );
    assert_eq!(
        view.added,
        string_set(&[main_added.as_str()]),
        "range-added nodes survive (multi-commit range, not just parent->focus)"
    );
    assert_eq!(view.removed, string_set(&[main_removed.as_str()]));
    assert_eq!(view.changed, string_set(&[shared.as_str()]));
    assert_eq!(
        view.provenance.len(),
        result.marks.len(),
        "every mark has provenance for the selected branch"
    );
    for (node, mark) in &result.marks {
        assert_eq!(
            view.provenance[node],
            MarkProvenance {
                branch: "main".to_string(),
                from: DiffSide::Revision("root".to_string()),
                to: DiffSide::WorkingTree,
                mark: *mark,
            },
            "provenance for {node}"
        );
    }
    assert_eq!(view.display_side, DiffSide::WorkingTree);
    assert_eq!(
        view.removed_sides,
        vec![DiffSide::Revision("root".to_string())]
    );
    assert_eq!(view.edge_marks.len(), 0, "no connectors in this fixture");
    assert_eq!(
        view.paths.len(),
        4,
        "added path deduped to one, removed path, shared path: {:?}",
        view.paths
    );
}

#[test]
fn accumulated_view_merges_in_selection_order_with_primary_last() {
    let (entries, refs, dag) = selection_fixture();
    let heads = branch_heads(&entries, &refs);
    let mut selection = ReplaySelection::from_listing(&entries, &refs, &dag);
    assert!(selection.toggle_branch("feature", &heads, &entries, &refs, &dag));
    assert!(selection.toggle_branch("hotfix", &heads, &entries, &refs, &dag));

    assert_eq!(selection.primary(), Some("hotfix"));
    let order: Vec<&str> = selection
        .merge_order()
        .iter()
        .map(|track| track.branch.as_str())
        .collect();
    assert_eq!(order, vec!["main", "feature", "hotfix"]);
    assert_eq!(order.last().copied(), selection.primary());

    let node = node_id(60);
    let mut results = BTreeMap::new();
    results.insert(
        "main".to_string(),
        from_snapshots(
            DiffSide::Revision("root".to_string()),
            DiffSide::WorkingTree,
            &Snapshot::new(),
            &snapshot(vec![decision_node(&node, "main added", &[], None)]),
        ),
    );
    results.insert(
        "feature".to_string(),
        from_snapshots(
            DiffSide::Revision("root".to_string()),
            DiffSide::Revision("f2".to_string()),
            &snapshot(vec![decision_node(&node, "feature base", &[], None)]),
            &snapshot(vec![decision_node(&node, "feature to", &[], None)]),
        ),
    );
    results.insert(
        "hotfix".to_string(),
        from_snapshots(
            DiffSide::Revision("root".to_string()),
            DiffSide::Revision("h1".to_string()),
            &snapshot(vec![decision_node(&node, "hotfix base", &[], None)]),
            &Snapshot::new(),
        ),
    );

    let view = AccumulatedView::from_results(&selection, &results);
    assert_eq!(
        view.marks.get(&node),
        Some(&Mark::Removed),
        "main added, feature changed, hotfix (primary, last) removed: primary wins"
    );
    assert_eq!(
        view.provenance[&node],
        MarkProvenance {
            branch: "hotfix".to_string(),
            from: DiffSide::Revision("root".to_string()),
            to: DiffSide::Revision("h1".to_string()),
            mark: Mark::Removed,
        }
    );
    assert_eq!(
        view.display_side,
        DiffSide::Revision("h1".to_string()),
        "display side follows the primary (hotfix) track focus"
    );
}

#[test]
fn accumulated_view_merges_three_branches_of_two_hundred_marks_cheaply() {
    let (entries, refs, dag) = selection_fixture();
    let heads = branch_heads(&entries, &refs);
    let mut selection = ReplaySelection::from_listing(&entries, &refs, &dag);
    assert!(selection.toggle_branch("feature", &heads, &entries, &refs, &dag));
    assert!(selection.toggle_branch("hotfix", &heads, &entries, &refs, &dag));

    let empty_graph = deccy::diff::diff(&Snapshot::new(), &Snapshot::new());
    let branch_side = |branch: &str| match branch {
        "main" => (
            DiffSide::Revision("root".to_string()),
            DiffSide::WorkingTree,
        ),
        "feature" => (
            DiffSide::Revision("root".to_string()),
            DiffSide::Revision("f2".to_string()),
        ),
        "hotfix" => (
            DiffSide::Revision("root".to_string()),
            DiffSide::Revision("h1".to_string()),
        ),
        other => panic!("unexpected branch {other}"),
    };

    let mut results = BTreeMap::new();
    for branch in ["main", "feature", "hotfix"] {
        let mut marks = BTreeMap::new();
        for index in 0..200u32 {
            let mark = match index % 3 {
                0 => Mark::Added,
                1 => Mark::Changed,
                _ => Mark::Removed,
            };
            marks.insert(format!("{branch}-node-{index:03}"), mark);
        }
        let (from, to) = branch_side(branch);
        results.insert(
            branch.to_string(),
            DiffResult {
                from,
                to,
                graph: empty_graph.clone(),
                from_snapshot: Snapshot::new(),
                to_snapshot: Snapshot::new(),
                marks,
            },
        );
    }

    let started = Instant::now();
    let view = AccumulatedView::from_results(&selection, &results);
    let elapsed = started.elapsed();

    assert_eq!(view.marks.len(), 600);
    assert_eq!(view.provenance.len(), 600);
    assert_eq!(
        view.added.len() + view.removed.len() + view.changed.len(),
        600
    );
    assert!(
        elapsed < Duration::from_secs(5),
        "merging 3x200 marks should be cheap, took {elapsed:?}"
    );
}

// ---------------------------------------------------------------------------
// 5. model::with_removed_snapshots
// ---------------------------------------------------------------------------

#[test]
fn with_removed_snapshots_merges_multiple_bases_prunes_ghosts_and_is_idempotent() {
    let kept_dec = node_id(200);
    let base_conn = node_id(201);
    let gone_dec1 = node_id(202);
    let gone_conn1 = node_id(203);
    let gone_dec2 = node_id(204);
    let gone_conn2 = node_id(205);
    let ghost_gone = node_id(206);
    let still_missing = node_id(207);
    let dup_gone = node_id(208);
    let dup_conn = node_id(209);

    let base_snapshot = snapshot(vec![
        decision_node(&kept_dec, "kept", &[], None),
        connector_node(
            &base_conn,
            "base connector",
            &[&kept_dec],
            &[&ghost_gone, &still_missing],
        ),
    ]);
    let base = Model::from_snapshot("/unused", &base_snapshot, deccy::vcs::Backend::None);
    assert!(
        base.ghosts.contains_key(&ghost_gone) && base.ghosts.contains_key(&still_missing),
        "fixture starts with both dangling ghosts: {:?}",
        base.ghosts.keys().collect::<Vec<_>>()
    );

    let snap1 = snapshot(vec![
        decision_node(&ghost_gone, "resurrected ghost", &[], None),
        decision_node(&gone_dec1, "gone one", &[], None),
        connector_node(
            &gone_conn1,
            "gone connector one",
            &[&kept_dec],
            &[&gone_dec1],
        ),
        decision_node(&dup_gone, "shared removed decision", &[], None),
        connector_node(&dup_conn, "shared removed connector", &[&kept_dec], &[]),
    ]);
    let snap2 = snapshot(vec![
        decision_node(&gone_dec2, "gone two", &[], None),
        connector_node(
            &gone_conn2,
            "gone connector two",
            &[&kept_dec],
            &[&gone_dec2],
        ),
        decision_node(&dup_gone, "shared removed decision", &[], None),
        connector_node(&dup_conn, "shared removed connector", &[&kept_dec], &[]),
    ]);

    let out = with_removed_snapshots(&base, &[&snap1, &snap2]);

    // Every unique from-only node becomes a card, duplicates across snapshots
    // are added once, and base nodes stay.
    let expected_added = [
        &ghost_gone,
        &gone_dec1,
        &gone_conn1,
        &gone_dec2,
        &gone_conn2,
        &dup_gone,
        &dup_conn,
    ];
    assert_eq!(
        out.nodes.len(),
        base.nodes.len() + expected_added.len(),
        "one card per unique removed id: {:?}",
        out.nodes.keys().collect::<Vec<_>>()
    );
    assert!(out.nodes.contains_key(&kept_dec));
    assert!(out.nodes.contains_key(&base_conn));
    for id in expected_added {
        assert!(
            out.nodes.contains_key(id),
            "missing removed card {id}: {:?}",
            out.nodes.keys().collect::<Vec<_>>()
        );
    }

    // A ghost whose id a removed card now owns is pruned; the other ghost stays.
    assert!(
        !out.ghosts.contains_key(&ghost_gone),
        "the replaced ghost must be pruned: {:?}",
        out.ghosts.keys().collect::<Vec<_>>()
    );
    assert!(
        out.ghosts.contains_key(&still_missing),
        "the unrelated ghost must stay: {:?}",
        out.ghosts.keys().collect::<Vec<_>>()
    );

    // Edges from both removed branches are present, merged by (from, to)
    // without duplicates or repeated ends.
    let find_edge = |from: &str, to: &str| {
        let matches: Vec<_> = out
            .edges
            .iter()
            .filter(|edge| edge.from == from && edge.to == to)
            .collect();
        assert_eq!(
            matches.len(),
            1,
            "exactly one edge {from} -> {to}: {:#?}",
            out.edges
        );
        matches[0].clone()
    };
    let edge1 = find_edge(&gone_conn1, &kept_dec);
    assert_eq!(edge1.ends, vec![crate::model::End::Head]);
    let edge1_tail = find_edge(&gone_dec1, &gone_conn1);
    assert_eq!(edge1_tail.ends, vec![crate::model::End::Tail]);
    let edge2 = find_edge(&gone_conn2, &kept_dec);
    assert_eq!(edge2.ends, vec![crate::model::End::Head]);
    let edge2_tail = find_edge(&gone_dec2, &gone_conn2);
    assert_eq!(edge2_tail.ends, vec![crate::model::End::Tail]);
    let dup_edge = find_edge(&dup_conn, &kept_dec);
    assert_eq!(
        dup_edge.ends,
        vec![crate::model::End::Head],
        "a connector present in both snapshots contributes its edge and end once"
    );

    // Order is recomputed: decisions before connectors, then id, with no
    // duplicate entry per removed id.
    let mut expected_order: Vec<String> = out.nodes.keys().cloned().collect();
    let nodes = &out.nodes;
    expected_order.sort_by(|left, right| {
        let rank = |id: &String| match nodes[id].kind {
            Kind::Decision => 0u8,
            Kind::Connector => 1u8,
        };
        rank(left).cmp(&rank(right)).then_with(|| left.cmp(right))
    });
    assert_eq!(
        out.order, expected_order,
        "order is re-sorted decisions/connectors then id, with no duplicate id"
    );
    assert_eq!(
        out.order.len(),
        out.nodes.len(),
        "order holds exactly one entry per node"
    );

    // Shorts are recomputed over nodes plus ghosts, including the long shared
    // prefix ids.
    let mut all_ids: Vec<String> = out.nodes.keys().chain(out.ghosts.keys()).cloned().collect();
    all_ids.sort();
    all_ids.dedup();
    for (id, node) in &out.nodes {
        assert_eq!(
            node.short,
            deccy::ids::abbreviate(&all_ids, id),
            "node {id} abbreviation is recomputed over nodes plus ghosts"
        );
    }
    for (id, ghost) in &out.ghosts {
        assert_eq!(
            ghost.short,
            deccy::ids::abbreviate(&all_ids, id),
            "ghost {id} abbreviation is recomputed over nodes plus ghosts"
        );
    }

    // Applying the same snapshots again is a no-op.
    assert_eq!(
        with_removed_snapshots(&out, &[&snap1, &snap2]),
        out,
        "with_removed_snapshots is idempotent"
    );

    // A single snapshot is equivalent to the existing with_removed helper, and
    // an empty snapshot list returns the base unchanged.
    assert_eq!(
        with_removed_snapshots(&base, &[&snap1]),
        with_removed(&base, &snap1),
        "one snapshot matches with_removed"
    );
    assert_eq!(
        with_removed_snapshots(&base, &[&snap2]),
        with_removed(&base, &snap2),
        "one snapshot matches with_removed"
    );
    assert_eq!(
        with_removed_snapshots(&base, &[]),
        base,
        "no snapshots leaves the base unchanged"
    );
}

// ---------------------------------------------------------------------------
// Judge round: adversarial edge cases across branch heads, fork bases,
// replay tracks, accumulated merges and multi-base removed snapshots.
// ---------------------------------------------------------------------------

#[test]
fn branch_heads_match_parsed_jj_and_git_listing_shapes() {
    use crate::revisions::{parse, parse_refs};
    use deccy::vcs::Backend;

    // jj: a working-copy change with no bookmark, a side tip with no ref, a
    // bookmarked parent (`main` and `dev` both on p) and the root.
    let jj_log = "\
wwww\n\
cw\n\
wip\n\
pppp\n\
true\n\
uuuu\n\
cu\n\
side tip\n\
rrrr\n\
false\n\
pppp\n\
cp\n\
main tip\n\
rrrr\n\
false\n\
rrrr\n\
cr\n\
root\n\
\n\
false\n";
    let jj_refs = "\
pppp\n\
main dev\n\
false\n\
wwww\n\
\n\
true\n";
    let jj_entries = parse(Backend::Jj, jj_log);
    let jj_named = parse_refs(Backend::Jj, jj_refs);
    assert_eq!(jj_entries.len(), 4, "jj parser reads all four revisions");
    assert_eq!(
        jj_named,
        vec![
            named_ref("main", "pppp", false),
            named_ref("dev", "pppp", false),
        ],
        "bookmarks on a non-working-copy revision parse in listing order"
    );
    let jj_heads = branch_heads(&jj_entries, &jj_named);
    assert_eq!(
        jj_heads,
        vec![
            BranchHead {
                branch: "main".to_string(),
                revision: "pppp".to_string(),
                current: false,
            },
            BranchHead {
                branch: "dev".to_string(),
                revision: "pppp".to_string(),
                current: false,
            },
            BranchHead {
                branch: "working tree".to_string(),
                revision: "wwww".to_string(),
                current: true,
            },
            BranchHead {
                branch: "detached".to_string(),
                revision: "uuuu".to_string(),
                current: false,
            },
        ],
        "real bookmarks first, then one synthetic head per un-ref'd label"
    );
    assert_eq!(
        ReplaySelection::current_branch_label(&jj_entries, &jj_named),
        Some("working tree".to_string()),
        "with no current ref the first projected jj row names the default branch"
    );

    // git: HEAD -> main sharing its commit with origin/main, a feature branch,
    // and a root row whose branch is inherited from the first child.
    let git_log = "\
cccc\tbbbb\tmain tip\tHEAD -> main, origin/main\n\
dddd\tbbbb\tfeature tip\tfeature\n\
bbbb\t\troot\t\n";
    let git_refs = "*\tmain\tcccc\n \
                    \tfeature\tdddd\n \
                    \torigin/main\tcccc\n";
    let git_entries = parse(Backend::Git, git_log);
    let git_named = parse_refs(Backend::Git, git_refs);
    assert_eq!(git_entries.len(), 3);
    assert!(git_entries[0].working_copy, "HEAD decoration marks the HEAD row");
    assert_eq!(
        branch_heads(&git_entries, &git_named),
        vec![
            BranchHead {
                branch: "main".to_string(),
                revision: "cccc".to_string(),
                current: true,
            },
            BranchHead {
                branch: "feature".to_string(),
                revision: "dddd".to_string(),
                current: false,
            },
            BranchHead {
                branch: "origin/main".to_string(),
                revision: "cccc".to_string(),
                current: false,
            },
        ],
        "git refs keep listing order and current flag; no synthetic head is added for shared tips"
    );

    // Repeated un-ref'd rows share the same synthetic label and collapse to one
    // head at the first (newest) row; duplicate ref entries are not duplicated.
    let repeated_entries = vec![
        entry("u1", "side one", &["r"], false),
        entry("u2", "side two", &["r"], false),
        entry("r", "root", &[], false),
    ];
    let heads = branch_heads(&repeated_entries, &[]);
    assert_eq!(
        heads,
        vec![BranchHead {
            branch: "detached".to_string(),
            revision: "u1".to_string(),
            current: true,
        }],
        "one synthetic head per un-ref'd branch label at its newest row; with no ref at all the first row's label is the default"
    );
}

#[test]
fn fork_base_octopus_duplicate_and_undescribed_cases_follow_first_parent() {
    // Octopus head M with parents [m2, s2, t2]: only the first parent is on the
    // replay path, but reachability from every other head counts all parents.
    let mut dag = HistoryDag::new();
    dag.insert("r", &[]);
    dag.insert("a", &["r"]);
    dag.insert("m1", &["a"]);
    dag.insert("m2", &["m1"]);
    dag.insert("s1", &["a"]);
    dag.insert("s2", &["s1"]);
    dag.insert("t1", &["a"]);
    dag.insert("t2", &["t1"]);
    dag.insert("M", &["m2", "s2", "t2"]);

    assert_eq!(
        fork_base(&dag, "M", &strings(&["s2"])),
        "a",
        "side head coverage starts at the fork of the merge side"
    );
    assert_eq!(
        fork_base(&dag, "M", &strings(&["s2", "s2", "s2"])),
        "a",
        "duplicate other heads do not change the base"
    );
    assert_eq!(
        fork_base(&dag, "M", &strings(&["m2", "s2", "t2"])),
        "m2",
        "the only exclusive first-parent commit is the octopus merge itself"
    );
    assert_eq!(
        fork_base(&dag, "m2", &strings(&["M"])),
        "r",
        "a head that is an ancestor of another head falls back to root"
    );

    // A head whose first parent is undescribed cannot use that parent as base.
    let mut truncated = HistoryDag::new();
    truncated.insert("child", &["missing-parent"]);
    assert_eq!(
        fork_base(&truncated, "child", &[]),
        "child",
        "undescribed first parents leave the described head as its own base"
    );

    // Duplicate parents in one revision are harmless.
    let mut duplicate = HistoryDag::new();
    duplicate.insert("r2", &[]);
    duplicate.insert("m", &["r2", "r2"]);
    assert_eq!(fork_base(&duplicate, "m", &[]), "r2");
}

#[test]
fn fork_base_cycle_keeps_every_exclusive_commit_in_the_branch_range() {
    // A malformed cyclic DAG must still terminate. With no other heads every
    // path commit is exclusive; the base must not jump past the exclusive
    // commit to a cyclic "parent" that is actually newer than it.
    let mut dag = HistoryDag::new();
    dag.insert("a", &["b"]);
    dag.insert("b", &["a"]);

    let base = fork_base(&dag, "a", &[]);
    assert!(
        ["a", "b"].contains(&base.as_str()),
        "base must stay on the cyclic path"
    );
    assert_eq!(
        base, "b",
        "the root fallback is the oldest commit on the path, keeping b in base..=head"
    );

    // A 3-cycle must also fall back to the oldest path commit.
    let mut three = HistoryDag::new();
    three.insert("x", &["y"]);
    three.insert("y", &["z"]);
    three.insert("z", &["x"]);
    assert_eq!(
        fork_base(&three, "x", &[]),
        "z",
        "the oldest commit on a 3-cycle is the root fallback"
    );
}

#[test]
fn set_base_clamps_focus_to_new_base_when_base_moves_past_focus() {
    let (entries, refs, dag) = selection_fixture();
    let mut selection = ReplaySelection::from_listing(&entries, &refs, &dag);
    // Main positions: [root, a, m1, c, WorkingTree].
    assert!(selection.set_focus("main", commit("a")));
    assert!(
        selection.set_base("main", "m1", &dag),
        "m1 is on main's first-parent path"
    );
    let main = selection.track("main").expect("main track");
    assert_eq!(
        main.positions,
        vec![commit("m1"), commit("c"), RevisionId::WorkingTree]
    );
    assert_eq!(
        main.focus,
        commit("m1"),
        "a focus older than the new base clamps to the new base, not the head"
    );
    assert_eq!(main.focus_index(), Some(0));
}

#[test]
fn reset_base_clamps_focus_to_fork_base_when_focus_was_before_it() {
    // main2/f1 fork from `a`, so feature's fork base against main is `a`, not
    // the root commit.
    let mut dag = HistoryDag::new();
    dag.insert("root", &[]);
    dag.insert("a", &["root"]);
    dag.insert("m1", &["a"]);
    dag.insert("m2", &["m1"]);
    dag.insert("f1", &["a"]);
    dag.insert("f2", &["f1"]);
    let entries = vec![
        entry("m2", "main tip", &["m1"], true),
        entry("f2", "feature tip", &["f1"], false),
        entry("m1", "main one", &["a"], false),
        entry("f1", "feature one", &["a"], false),
        entry("a", "fork", &["root"], false),
        entry("root", "root", &[], false),
    ];
    let refs = vec![
        named_ref("main", "m2", true),
        named_ref("feature", "f2", false),
    ];
    let heads = branch_heads(&entries, &refs);
    let mut selection = ReplaySelection::from_listing(&entries, &refs, &dag);
    assert!(selection.toggle_branch("feature", &heads, &entries, &refs, &dag));
    // Feature is primary now; its fork base against main(m2) is `a`.
    assert_eq!(selection.track("feature").unwrap().base, "a");
    assert!(selection.set_base("feature", "root", &dag));
    assert!(selection.set_focus("feature", commit("root")));
    assert!(selection.reset_base("feature", &strings(&["m2"]), &dag));
    let feature = selection.track("feature").unwrap();
    assert_eq!(feature.base, "a", "fork base restored");
    assert_eq!(
        feature.focus,
        commit("a"),
        "a focus older than the restored fork base clamps to the base"
    );
    assert_eq!(feature.focus_index(), Some(0));
}

#[test]
fn accumulated_view_merges_edge_priority_summaries_and_pin_changes_with_primary_last() {
    let (entries, refs, dag) = selection_fixture();
    let heads = branch_heads(&entries, &refs);
    let mut selection = ReplaySelection::from_listing(&entries, &refs, &dag);
    assert!(selection.toggle_branch("feature", &heads, &entries, &refs, &dag));
    assert!(selection.set_base("main", "a", &dag));
    assert_eq!(selection.primary(), Some("feature"));

    let a = node_id(300);
    let b = node_id(301);
    let c = node_id(302); // removed on main, added on feature (primary)
    let d = node_id(303); // changed on both; feature (primary) wins summary
    let e = node_id(304); // added on main only
    let p = node_id(305); // connector changed on main, unchanged on feature

    let base_p = connector_node(&p, "p base", &[&a], &[&b]);
    let mut repinned_p = connector_node(&p, "p changed", &[&a], &[]);
    repinned_p.record.head[0].at = "c".repeat(64);

    let main_from = snapshot(vec![
        decision_node(&a, "a", &[], None),
        decision_node(&b, "b", &[], None),
        connector_node(&c, "c base", &[&a], &[]),
        decision_node(&d, "d base", &[], None),
        base_p.clone(),
    ]);
    let main_to = snapshot(vec![
        decision_node(&a, "a", &[], None),
        decision_node(&b, "b", &[], None),
        decision_node(&d, "d main", &[], None),
        decision_node(&e, "e added", &[], None),
        repinned_p,
    ]);
    let feature_from = snapshot(vec![
        decision_node(&a, "a", &[], None),
        decision_node(&b, "b", &[], None),
        decision_node(&d, "d base", &[], None),
        base_p.clone(),
    ]);
    let feature_to = snapshot(vec![
        decision_node(&a, "a", &[], None),
        decision_node(&b, "b", &[], None),
        connector_node(&c, "c feature", &[&a], &[]),
        decision_node(&d, "d feature", &["src/d.rs"], None),
        base_p,
    ]);

    let mut results = BTreeMap::new();
    results.insert(
        "main".to_string(),
        from_snapshots(
            DiffSide::Revision("a".to_string()),
            DiffSide::WorkingTree,
            &main_from,
            &main_to,
        ),
    );
    results.insert(
        "feature".to_string(),
        from_snapshots(
            DiffSide::Revision("root".to_string()),
            DiffSide::Revision("f2".to_string()),
            &feature_from,
            &feature_to,
        ),
    );

    let view = AccumulatedView::from_results(&selection, &results);

    assert_eq!(view.marks.get(&c), Some(&Mark::Added), "primary (feature) adds c");
    assert_eq!(view.marks.get(&d), Some(&Mark::Changed));
    assert_eq!(view.marks.get(&e), Some(&Mark::Added));
    assert_eq!(
        view.edge_marks.get(&(c.clone(), a.clone())),
        Some(&Mark::Removed),
        "Removed on main beats Added on primary feature for the same directed edge"
    );
    assert_eq!(
        view.edge_marks.get(&(p.clone(), a.clone())),
        Some(&Mark::Changed),
        "a repinned head pin marks its connector edge Changed"
    );
    assert_eq!(
        view.edge_marks.get(&(b.clone(), p.clone())),
        Some(&Mark::Removed),
        "a removed tail pin marks its connector edge Removed"
    );
    assert_eq!(view.changed_summaries.len(), 2);
    let d_summary = &view.changed_summaries[&d];
    assert!(
        d_summary.contains("claims"),
        "primary feature's claims change must win summary: {d_summary:?}"
    );
    let p_summary = &view.changed_summaries[&p];
    assert!(
        p_summary.contains("pins"),
        "changed connector summary names pin changes: {p_summary:?}"
    );
    assert!(
        !view.changed_summaries.contains_key(&e)
            && !view.changed_summaries.contains_key(&c),
        "added/removed nodes carry no changed summary"
    );
    assert_eq!(
        view.removed_sides,
        vec![DiffSide::Revision("a".to_string())],
        "only main removed nodes, so only its base side contributes"
    );
    assert_eq!(view.display_side, DiffSide::Revision("f2".to_string()));
}

#[test]
fn accumulated_view_handles_empty_selection_empty_results_and_missing_branch_results() {
    // Empty selection ignores any results: nothing is marked and the display
    // side falls back to the working tree.
    let empty = ReplaySelection::new();
    let mut results = BTreeMap::new();
    results.insert(
        "ghost".to_string(),
        from_snapshots(
            DiffSide::Revision("r".to_string()),
            DiffSide::WorkingTree,
            &snapshot(vec![decision_node(&node_id(400), "gone", &[], None)]),
            &Snapshot::new(),
        ),
    );
    let view = AccumulatedView::from_results(&empty, &results);
    assert!(view.marks.is_empty());
    assert!(view.provenance.is_empty());
    assert!(view.edge_marks.is_empty());
    assert!(view.paths.is_empty());
    assert!(view.removed_sides.is_empty());
    assert_eq!(view.display_side, DiffSide::WorkingTree);

    // Empty results for a non-empty selection yields an empty union but keeps
    // the primary track's focus side as display side.
    let (entries, refs, dag) = selection_fixture();
    let heads = branch_heads(&entries, &refs);
    let mut selection = ReplaySelection::from_listing(&entries, &refs, &dag);
    assert!(selection.toggle_branch("feature", &heads, &entries, &refs, &dag));
    let view = AccumulatedView::from_results(&selection, &BTreeMap::new());
    assert!(view.marks.is_empty());
    assert_eq!(
        view.display_side,
        DiffSide::Revision("f2".to_string()),
        "display side follows the primary track even without an answered result"
    );

    // A selected branch with no result is skipped; the present branch still
    // contributes marks/provenance/removed sides.
    let gone = node_id(401);
    let main_result = from_snapshots(
        DiffSide::Revision("root".to_string()),
        DiffSide::WorkingTree,
        &snapshot(vec![decision_node(&gone, "gone", &[], None)]),
        &Snapshot::new(),
    );
    let mut partial = BTreeMap::new();
    partial.insert("main".to_string(), main_result);
    let view = AccumulatedView::from_results(&selection, &partial);
    assert_eq!(view.marks.get(&gone), Some(&Mark::Removed));
    assert_eq!(view.provenance[&gone].branch, "main");
    assert_eq!(
        view.removed_sides,
        vec![DiffSide::Revision("root".to_string())]
    );
    assert_eq!(view.display_side, DiffSide::Revision("f2".to_string()));

    // A single selected branch with its result missing is all empty.
    let only_main = ReplaySelection::from_listing(&entries, &refs, &dag);
    let view = AccumulatedView::from_results(&only_main, &BTreeMap::new());
    assert!(view.marks.is_empty());
    assert_eq!(view.display_side, DiffSide::WorkingTree);
}

#[test]
fn with_removed_snapshots_merges_head_and_tail_ends_and_keeps_first_duplicate_card() {
    let kept = node_id(500);
    let conn_a = node_id(501);
    let conn_b = node_id(502);
    let dup = node_id(503);

    let base = Model::from_snapshot(
        "/unused",
        &snapshot(vec![decision_node(&kept, "kept", &[], None)]),
        deccy::vcs::Backend::None,
    );

    // Snapshot one has connector A head-pinning B (A -> B Head) and a duplicate
    // decision whose first card must win.
    let snap_one = snapshot(vec![
        connector_node(&conn_a, "a", &[&conn_b], &[]),
        decision_node(&dup, "first duplicate title", &["src/first.rs"], None),
    ]);
    // Snapshot two has connector B tail-pinning A (A -> B Tail), plus the same
    // duplicate id with different content.
    let snap_two = snapshot(vec![
        connector_node(&conn_b, "b", &[], &[&conn_a]),
        decision_node(&dup, "second duplicate title", &["src/second.rs"], None),
    ]);

    let out = with_removed_snapshots(&base, &[&snap_one, &snap_two]);
    let matching: Vec<_> = out
        .edges
        .iter()
        .filter(|edge| edge.from == conn_a && edge.to == conn_b)
        .collect();
    assert_eq!(
        matching.len(),
        1,
        "one edge pair with both ends merged, no duplicate: {:#?}",
        out.edges
    );
    assert_eq!(
        matching[0].ends,
        vec![crate::model::End::Head, crate::model::End::Tail],
        "head and tail ends from separate snapshots merge without duplicates"
    );
    assert_eq!(
        out.nodes[&dup].title, "first duplicate title",
        "the first removed card for a duplicate id wins"
    );
    assert_eq!(
        out.nodes[&dup].claims[0].path, "src/first.rs",
        "the duplicate card keeps the first snapshot's claims"
    );
    assert_eq!(
        with_removed_snapshots(&out, &[&snap_one, &snap_two]),
        out,
        "applying the snapshots again is idempotent even with duplicate ids"
    );
}
