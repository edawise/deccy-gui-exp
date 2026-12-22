//! RED contract tests for Stage D: one version-stack abstraction shared by the
//! history lens and conflict resolution, plus the remaining history UI work.
//!
//! No production code is changed by this module. These tests describe the API
//! they need and are expected to fail to compile until it exists; every new
//! name is kept here so the compile error stays focused.
//!
//! # Intended API
//!
//! ```text
//! // src/history_view.rs
//! pub(crate) struct VersionStackEntry {
//!     pub label: String,      // the version's own label (branch/stage/digest)
//!     pub detail: String,     // where it came from (origin revision, role, state)
//!     pub digest: String,     // content identity
//!     pub absent: bool,       // a side the VCS reports as deleted/absent
//! }
//! pub(crate) struct VersionStackModel {
//!     pub subject: String,    // node id for history, path or node for conflict
//!     pub entries: Vec<VersionStackEntry>,
//!     pub current: usize,     // the front entry
//! }
//! impl VersionStackModel {
//!     pub fn front(&self) -> Option<&VersionStackEntry>;
//!     pub fn is_empty(&self) -> bool;
//! }
//! impl StackInfo {
//!     pub fn model(&self) -> VersionStackModel;
//! }
//! impl HistoryVersions {
//!     pub fn entry_label(&self, index: usize) -> Option<String>;   // "<branch> · <commit>"
//!     pub fn introduced_in(&self, index: usize) -> Option<String>; // "introduced in <commit>"
//! }
//! impl HistoryView {
//!     pub fn branches(&self) -> Vec<String>;
//!     pub fn branch_filter(&self) -> &str;
//!     pub fn set_branch_filter(&mut self, filter: &str);
//!     pub fn filtered_branches(&self) -> Vec<String>; // primary always first/visible
//!     pub fn shows_layers(&self) -> bool;
//!     pub fn toggle_layers(&mut self);
//!     pub fn shows_origins(&self) -> bool;
//!     pub fn toggle_origins(&mut self);
//!     /// Record a failed edge of the current range generation. False when the
//!     /// request or edge is stale; a new range generation clears old errors.
//!     pub fn record_layer_failure(&mut self, request: RequestId, edge: EdgeKey, message: &str) -> bool;
//!     pub fn layer_error(&self, edge: &EdgeKey) -> Option<&str>;
//!     pub fn range_errors(&self) -> BTreeMap<EdgeKey, String>;
//! }
//!
//! // src/conflict_view.rs
//! pub(crate) enum ConflictVersionRole { Base, Side(usize) }
//! pub(crate) struct ConflictVersion {
//!     pub label: String,          // the VCS label, verbatim
//!     pub role: ConflictVersionRole,
//!     pub state: SideState,
//!     pub identity: String,       // VCS blob id when known, else content identity
//! }
//! impl ConflictVersion {
//!     pub fn is_absent(&self) -> bool;
//! }
//! pub(crate) struct ConflictStack {
//!     pub path: String,
//!     pub node: Option<String>,   // Some(id) only for a record conflict
//!     pub versions: Vec<ConflictVersion>, // base first, then sides
//!     pub current: usize,
//! }
//! impl ConflictStack {
//!     pub fn from_document(document: &ConflictDocument) -> Self;
//!     pub fn for_row(row: &ConflictRow, document: &ConflictDocument) -> Self;
//!     pub fn front(&self) -> Option<&ConflictVersion>;
//!     pub fn labels(&self) -> Vec<&str>;
//!     pub fn takeable(&self) -> Vec<usize>;       // version indices, never the base
//!     pub fn side_index(&self, version: usize) -> Option<usize>; // document side
//!     pub fn model(&self) -> VersionStackModel;
//! }
//!
//! // src/view.rs
//! impl AppView {
//!     pub fn conflict_stack(&self) -> Option<ConflictStack>;
//!     pub fn can_take_conflict_version(&self, version: usize) -> bool;
//!     pub fn take_conflict_version(&mut self, version: usize, cx: &mut Context<Self>) -> bool;
//!     pub fn can_compare_history_version_with_focus(&self, index: usize) -> bool;
//!     pub fn compare_history_version_with_focus(&mut self, index: usize, cx: &mut Context<Self>);
//! }
//! ```
//!
//! # Stage D keymap additions
//!
//! `[` previous change, `]` next change, `b` branch picker, `l` toggle the
//! layer display, `o` toggle the origin display. None of them is recognized
//! while search owns the keyboard, and none fires with a modifier.
//!
//! Every new stack type derives `Clone, Debug, PartialEq, Eq`.
//!
//! # Stack semantics
//!
//! A conflict stack lists the base first (when present) and then every side in
//! document order, including absent sides. `current` is the version whose
//! content matches the document's raw working text, preferring a side over the
//! base; it is 0 when nothing matches. `takeable()` names sides only, because a
//! base is not a resolution.

use crate::conflict_view::ConflictStack;
use crate::conflicts::{
    ConflictContentKind, ConflictDocument, ConflictRole, ConflictRow, ConflictSide, SideState,
};
use crate::history::{ChangeKind, ChangeLayer, EdgeKey, NodeVersion, RevisionId};
use crate::history_view::{
    HistoryListing, HistoryRow, HistoryView, RangeCoverage, StackInfo, VersionStackModel,
};
use crate::view::{intent, Intent};

// ---------------------------------------------------------------------------
// Shared fixtures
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

/// `r -> a -> {b, c} -> m`: five edges in the range `(r, m]`.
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

fn side(label: &str, id: Option<&str>, content: Option<&str>) -> ConflictSide {
    ConflictSide {
        label: label.to_string(),
        id: id.map(str::to_string),
        state: match content {
            Some(text) => SideState::Present(text.as_bytes().to_vec()),
            None => SideState::Absent,
        },
    }
}

fn document(
    path: &str,
    base: Option<ConflictSide>,
    sides: Vec<ConflictSide>,
    raw: Option<&str>,
) -> ConflictDocument {
    ConflictDocument {
        path: path.to_string(),
        backend: deccy::vcs::Backend::Git,
        base,
        sides,
        raw: raw.map(str::to_string),
        kind: ConflictContentKind::Text,
        regions: Vec::new(),
    }
}

/// A git-style document: stage 1 base, stage 2 ours, stage 3 theirs (absent).
/// The working text is the ours side, so that side is the front version.
fn git_document() -> ConflictDocument {
    document(
        "notes.txt",
        Some(side("stage 1 (base)", Some("oid-base"), Some("base\n"))),
        vec![
            side("stage 2 (ours)", Some("oid-ours"), Some("ours\n")),
            side("stage 3 (theirs)", Some("oid-theirs"), None),
        ],
        Some("ours\n"),
    )
}

fn no_mods() -> gpui::Modifiers {
    gpui::Modifiers {
        control: false,
        alt: false,
        shift: false,
        platform: false,
        function: false,
    }
}

// ---------------------------------------------------------------------------
// 1. Conflict-version stack model
// ---------------------------------------------------------------------------

#[test]
fn conflict_stack_lists_base_and_sides_with_vcs_labels_and_absent_sides() {
    let document = git_document();
    let stack = ConflictStack::from_document(&document);

    assert_eq!(stack.path, "notes.txt");
    assert_eq!(stack.node, None, "a document alone knows no deccy node");
    assert_eq!(
        stack.labels(),
        ["stage 1 (base)", "stage 2 (ours)", "stage 3 (theirs)"],
        "the stack keeps the VCS labels verbatim, base first"
    );
    assert_eq!(stack.versions.len(), 3);
    assert!(!stack.versions[0].is_absent());
    assert!(!stack.versions[1].is_absent());
    assert!(
        stack.versions[2].is_absent(),
        "an absent side is still a version the user can inspect and take"
    );
    assert_eq!(
        stack.takeable(),
        vec![1, 2],
        "the base is not a resolution; an absent side is (taking it deletes the file)"
    );
    assert_eq!(stack.side_index(0), None, "the base has no document side");
    assert_eq!(stack.side_index(1), Some(0));
    assert_eq!(stack.side_index(2), Some(1));

    assert_eq!(
        stack.current, 1,
        "the working text matches the ours side, so it fronts the stack"
    );
    assert_eq!(
        stack.front().map(|version| version.label.as_str()),
        Some("stage 2 (ours)")
    );
}

#[test]
fn conflict_stack_keeps_jj_labels_verbatim() {
    let document = ConflictDocument {
        path: "src.txt".to_string(),
        backend: deccy::vcs::Backend::Jj,
        base: Some(side("base", None, Some("common\n"))),
        sides: vec![
            side("abc123 first parent", None, Some("left\n")),
            side("def456 second parent", None, Some("right\n")),
        ],
        raw: Some("left\nright\n".to_string()),
        kind: ConflictContentKind::Text,
        regions: Vec::new(),
    };
    let stack = ConflictStack::from_document(&document);
    assert_eq!(
        stack.labels(),
        ["base", "abc123 first parent", "def456 second parent"],
        "jj labels are the VCS' own, never an ad-hoc ours/theirs relabel"
    );
    assert_eq!(stack.takeable(), vec![1, 2]);
}

#[test]
fn record_conflicts_map_to_the_node_id_while_other_roles_stay_file_scoped() {
    let record_document = git_document();
    let record = ConflictRow {
        path: record_document.path.clone(),
        role: ConflictRole::Record {
            id: "abc".to_string(),
        },
        side_count: Some(2),
    };
    let stack = ConflictStack::for_row(&record, &record_document);
    assert_eq!(
        stack.node.as_deref(),
        Some("abc"),
        "a record conflict names its deccy node"
    );

    let rationale_document = document(
        "rationale/abc.md",
        Some(side("stage 1 (base)", None, Some("base\n"))),
        vec![
            side("stage 2 (ours)", None, Some("ours\n")),
            side("stage 3 (theirs)", None, Some("theirs\n")),
        ],
        Some("<<<<<<< ours\n"),
    );
    let rationale = ConflictRow {
        path: rationale_document.path.clone(),
        role: ConflictRole::Rationale {
            node: "abc".to_string(),
            path: rationale_document.path.clone(),
        },
        side_count: Some(2),
    };
    let stack = ConflictStack::for_row(&rationale, &rationale_document);
    assert_eq!(
        stack.node, None,
        "a rationale conflict stays path scoped; its existing file workspace remains the editor"
    );
    assert_eq!(stack.path, "rationale/abc.md");
    assert_eq!(
        stack.versions.len(),
        3,
        "the file workspace still gets every version"
    );

    let claim_document = document(
        "claims/abc.json",
        None,
        vec![side("stage 2 (ours)", None, Some("left\n"))],
        Some("left\n"),
    );
    let claim = ConflictRow {
        path: claim_document.path.clone(),
        role: ConflictRole::Claim {
            owners: vec!["abc".to_string()],
            path: claim_document.path.clone(),
        },
        side_count: Some(1),
    };
    let stack = ConflictStack::for_row(&claim, &claim_document);
    assert_eq!(stack.node, None);
    assert_eq!(stack.labels(), ["stage 2 (ours)"]);
}

#[test]
fn history_and_conflict_stacks_share_one_version_stack_model() {
    let info = StackInfo {
        node: "n".to_string(),
        count: 2,
        versions: vec![
            NodeVersion::new("n", "d1", "src/n.rs", commit("a")),
            NodeVersion::new("n", "d2", "src/n.rs", commit("b")),
        ],
        current: 1,
    };
    let history_model: VersionStackModel = info.model();
    let conflict_model: VersionStackModel = ConflictStack::from_document(&git_document()).model();

    // Both UIs consume the same type, so labels cannot drift into ad-hoc lists.
    fn front_label(model: &VersionStackModel) -> Option<&str> {
        model.front().map(|entry| entry.label.as_str())
    }

    assert_eq!(history_model.subject, "n");
    assert_eq!(history_model.entries.len(), 2);
    assert_eq!(history_model.current, 1);
    assert_eq!(history_model.front().unwrap().digest, "d2");
    assert_eq!(
        history_model.entries[0].detail, "a",
        "the origin change is the entry's detail"
    );
    assert_eq!(conflict_model.subject, "notes.txt");
    assert_eq!(conflict_model.entries.len(), 3);
    assert_eq!(conflict_model.current, 1);
    assert!(conflict_model.entries[2].absent);
    assert!(front_label(&history_model).is_some());
    assert_eq!(front_label(&conflict_model), Some("stage 2 (ours)"));
}

#[test]
fn conflict_version_identity_is_stable_and_distinguishes_content_from_absence() {
    let plain = |text: Option<&str>| {
        ConflictStack::from_document(&document(
            "f.txt",
            None,
            vec![side("side", None, text)],
            text,
        ))
    };
    let a = plain(Some("same\n"));
    let b = plain(Some("same\n"));
    let different = plain(Some("other\n"));
    let absent = plain(None);
    let empty = plain(Some(""));

    assert_eq!(
        a.versions[0].identity, b.versions[0].identity,
        "identical content has one identity"
    );
    assert_ne!(
        a.versions[0].identity, different.versions[0].identity,
        "different content has a different identity"
    );
    assert_ne!(
        absent.versions[0].identity, empty.versions[0].identity,
        "an absent side is not an empty file"
    );
    assert_eq!(
        ConflictStack::from_document(&git_document()).versions,
        ConflictStack::from_document(&git_document()).versions,
        "the stack is deterministic"
    );
}

// ---------------------------------------------------------------------------
// 2/3. Take gating and shared stack reachability are AppView tests below.

// ---------------------------------------------------------------------------
// 4. Branch search and pinning
// ---------------------------------------------------------------------------

fn multi_branch_history() -> HistoryView {
    let mut history = HistoryView::new();
    history.set_listing(HistoryListing::Ready(vec![
        row("m1", &[], "main"),
        row("f1", &["m1"], "feature/x"),
        row("g1", &["m1"], "Feature/Y"),
    ]));
    assert!(history.select_branch("main", "m1"));
    history
}

#[test]
fn branch_filter_is_case_insensitive_pins_the_primary_and_clearing_restores_all() {
    let mut history = multi_branch_history();
    let all = history.branches();
    assert_eq!(all.len(), 3, "{all:?}");
    for branch in ["main", "feature/x", "Feature/Y"] {
        assert!(all.iter().any(|candidate| candidate == branch), "{all:?}");
    }
    assert_eq!(
        history.filtered_branches(),
        all,
        "an empty filter shows every branch"
    );

    history.set_branch_filter("FEATURE");
    let filtered = history.filtered_branches();
    assert_eq!(
        filtered.first().map(String::as_str),
        Some("main"),
        "the current/primary branch is pinned first and stays visible"
    );
    assert!(filtered.iter().any(|branch| branch == "feature/x"));
    assert!(filtered.iter().any(|branch| branch == "Feature/Y"));

    history.set_branch_filter("y");
    let filtered = history.filtered_branches();
    assert!(filtered.iter().any(|branch| branch == "Feature/Y"));
    assert!(!filtered.iter().any(|branch| branch == "feature/x"));
    assert!(
        filtered.iter().any(|branch| branch == "main"),
        "primary is still pinned"
    );

    history.set_branch_filter("");
    assert_eq!(
        history.filtered_branches(),
        all,
        "clearing restores every branch"
    );

    history.set_branch_filter("feature");
    assert!(
        history.select_branch("feature/x", "f1"),
        "a filtered branch is still selectable"
    );
    assert!(history.set_primary("feature/x"));
    assert_eq!(
        history.filtered_branches().first().map(String::as_str),
        Some("feature/x"),
        "promoting a filtered branch moves the pin"
    );

    history.toggle_collapsed();
    assert!(history.is_collapsed());
    assert_eq!(
        history.branch_filter(),
        "feature",
        "collapsing is presentation only and keeps the filter"
    );
}

// ---------------------------------------------------------------------------
// 5. Keyboard additions
// ---------------------------------------------------------------------------

#[test]
fn stage_d_keys_are_recognized_without_stealing_typing_or_firing_with_modifiers() {
    let plain = no_mods();
    assert_eq!(intent(&plain, "[", false), Some(Intent::PreviousChange));
    assert_eq!(intent(&plain, "]", false), Some(Intent::NextChange));
    assert_eq!(intent(&plain, "b", false), Some(Intent::BranchPicker));
    assert_eq!(intent(&plain, "l", false), Some(Intent::ToggleLayer));
    assert_eq!(intent(&plain, "o", false), Some(Intent::ToggleOrigin));

    // Existing bindings keep their meaning.
    assert_eq!(intent(&plain, "j", false), Some(Intent::Next));
    assert_eq!(intent(&plain, "k", false), Some(Intent::Prev));
    assert_eq!(intent(&plain, "/", false), Some(Intent::Search));
    assert_eq!(intent(&plain, "d", false), Some(Intent::ToggleDiff));
    assert_eq!(intent(&plain, "c", false), Some(Intent::ToggleConflicts));

    for key in ["[", "]", "b", "l", "o"] {
        assert_eq!(
            intent(&plain, key, true),
            None,
            "search keeps the typing meaning of {key}"
        );
    }

    let modified = gpui::Modifiers {
        control: false,
        alt: false,
        shift: false,
        platform: true,
        function: false,
    };
    for key in ["[", "]", "b", "l", "o"] {
        assert_eq!(
            intent(&modified, key, false),
            None,
            "a modified {key} is not the plain history binding"
        );
    }
}

#[test]
fn stage_d_keys_do_not_fire_with_shift() {
    let shift = gpui::Modifiers {
        shift: true,
        ..no_mods()
    };
    for key in ["[", "]", "b", "l", "o"] {
        assert_eq!(
            intent(&shift, key, false),
            None,
            "shift-{key} is typing, not a history shortcut"
        );
    }
}

#[test]
fn change_stepping_is_independent_of_follow() {
    let mut history = linear_history();
    let order: Vec<String> = ["r", "a", "b", "c"]
        .iter()
        .map(|id| id.to_string())
        .collect();
    assert!(history.follows());
    assert_eq!(
        history.previous_change(&order),
        Some(commit("c")),
        "the working tree steps to the newest listed change"
    );
    history.toggle_follow();
    assert!(!history.follows());
    assert_eq!(
        history.previous_change(&order),
        Some(commit("b")),
        "stepping still moves the focus with follow off"
    );
    assert_eq!(history.next_change(&order), Some(commit("c")));
}

// ---------------------------------------------------------------------------
// 6. Details/Versions origin and compare-with-focus are AppView tests below.

// ---------------------------------------------------------------------------
// 7. Per-layer failure locality
// ---------------------------------------------------------------------------

#[test]
fn a_failed_layer_keeps_the_other_layers_browsable_and_the_range_provisional() {
    let mut history = merge_history();
    history.focus_revision("main", "m");
    history.set_anchor("main", commit("r"));
    let dag = history.dag();
    let request = history.request_for_range(&dag).expect("uncached range");

    history.apply_answer(request, layer("r", "a", "x", ChangeKind::Changed, "dx"));
    assert!(history.record_layer_failure(request, edge("a", "b"), "unreadable revision b"));

    assert_eq!(
        history.layer_error(&edge("a", "b")),
        Some("unreadable revision b")
    );
    assert_eq!(history.layer_error(&edge("r", "a")), None);
    assert!(history.range_errors().contains_key(&edge("a", "b")));

    for (parent, child, node) in [("a", "c", "ac"), ("b", "m", "mb"), ("c", "m", "mc")] {
        history.apply_answer(request, layer(parent, child, node, ChangeKind::Added, node));
    }

    let marks = history.range_marks(&dag);
    assert_eq!(
        marks.get("x"),
        Some(&ChangeKind::Changed),
        "the answered layer still paints"
    );
    assert_eq!(marks.get("ac"), Some(&ChangeKind::Added));
    let state = history.range_state(&dag);
    assert!(
        state.stack("x").is_some(),
        "the composed state keeps the answered versions"
    );
    assert!(
        history
            .range_paths(&dag)
            .iter()
            .any(|path| path.node == "x"),
        "changed paths from answered layers stay listed"
    );

    let progress = history.range_progress(&dag);
    assert_eq!(progress.answered, 4);
    assert_eq!(progress.total, 5);
    assert_eq!(
        history.range_coverage(&dag),
        RangeCoverage::Provisional,
        "a failed edge is not final coverage, so counts must not be presented as final"
    );
    assert_eq!(history.focus(), commit("m"), "the cursor stays usable");

    // A new range generation drops the old failure; a late answer from the
    // superseded generation cannot add an error to the new one.
    history.focus_revision("main", "b");
    let fresh = history
        .request_for_range(&dag)
        .expect("the failed edge is still missing");
    assert_eq!(
        history.layer_error(&edge("a", "b")),
        None,
        "a new generation clears the previous layer errors"
    );
    assert!(
        !history.record_layer_failure(request, edge("b", "m"), "late failure"),
        "a stale request is refused"
    );
    assert_eq!(history.layer_error(&edge("b", "m")), None);
    assert!(history.record_layer_failure(fresh, edge("a", "b"), "still unreadable"));
    assert_eq!(
        history.layer_error(&edge("a", "b")),
        Some("still unreadable")
    );
}

#[test]
fn a_successful_retry_clears_the_layer_error_and_restores_final_coverage() {
    let mut history = merge_history();
    history.focus_revision("main", "m");
    history.set_anchor("main", commit("r"));
    let dag = history.dag();
    let request = history.request_for_range(&dag).expect("uncached range");
    let failed = edge("a", "b");
    assert!(history.record_layer_failure(request, failed.clone(), "transient"));

    for (parent, child, node) in [
        ("r", "a", "x"),
        ("a", "b", "y"),
        ("a", "c", "z"),
        ("b", "m", "w"),
        ("c", "m", "v"),
    ] {
        history.apply_answer(request, layer(parent, child, node, ChangeKind::Changed, node));
    }

    assert_eq!(
        history.layer_error(&failed),
        None,
        "a successful retry clears the failure it retried"
    );
    assert_eq!(
        history.range_coverage(&dag),
        RangeCoverage::Final,
        "with every edge answered and no failure left the range is final"
    );
}

#[test]
fn leaving_the_range_clears_the_layer_errors_it_recorded() {
    let mut history = merge_history();
    history.focus_revision("main", "m");
    history.set_anchor("main", commit("r"));
    let dag = history.dag();
    let request = history.request_for_range(&dag).expect("uncached range");
    assert!(history.record_layer_failure(request, edge("a", "b"), "boom"));

    assert!(history.clear_anchor("main"));
    assert!(
        history.range_errors().is_empty(),
        "a layer error belongs to the range generation that recorded it"
    );
}

// ---------------------------------------------------------------------------
// 8. Toggle layer/origin display
// ---------------------------------------------------------------------------

#[test]
fn layer_and_origin_toggles_change_presentation_only() {
    let mut history = linear_history();
    history.focus_revision("main", "c");
    history.set_anchor("main", commit("b"));
    let dag = history.dag();
    let request = history.request_for_range(&dag).expect("uncached range");
    history.apply_answer(request, layer("b", "c", "x", ChangeKind::Changed, "d1"));

    let focus = history.focus();
    let marks = history.range_marks(&dag);
    let state_shape = |state: &crate::history::VersionState| {
        state
            .nodes()
            .map(|node| {
                (
                    node.to_string(),
                    state
                        .stack(node)
                        .map(|stack| stack.versions().to_vec())
                        .unwrap_or_default(),
                )
            })
            .collect::<Vec<(String, Vec<NodeVersion>)>>()
    };
    let state = state_shape(&history.range_state(&dag));
    let paths = history.range_paths(&dag);
    let breadcrumb = history.breadcrumb(&dag);

    assert!(history.shows_layers());
    assert!(history.shows_origins());
    history.toggle_layers();
    history.toggle_origins();
    assert!(!history.shows_layers());
    assert!(!history.shows_origins());

    assert_eq!(history.focus(), focus);
    assert_eq!(
        history.range_marks(&dag),
        marks,
        "toggling does not recompute marks"
    );
    assert_eq!(
        state_shape(&history.range_state(&dag)),
        state,
        "the composed state is untouched"
    );
    assert_eq!(history.range_paths(&dag), paths);
    assert_eq!(history.breadcrumb(&dag), breadcrumb);
    assert!(
        history.request_for_range(&dag).is_none(),
        "a presentation toggle never starts a compute"
    );

    history.toggle_layers();
    history.toggle_origins();
    assert!(history.shows_layers());
    assert!(history.shows_origins());
}

// ---------------------------------------------------------------------------
// 9. Coherence, take gating and the Versions rail in AppView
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
    use deccy::vcs::Backend;

    use super::{commit, git_document, layer, row};
    use crate::conflict_view;
    use crate::conflicts::{ConflictRole, ConflictRow, ConflictState};
    use crate::history::ChangeKind;
    use crate::history_view::HistoryListing;
    use crate::model::Model;
    use crate::view::AppView;

    static NEXT_STORE: AtomicUsize = AtomicUsize::new(0);

    struct Store {
        root: PathBuf,
        node: String,
    }

    impl Store {
        fn new(name: &str) -> Store {
            let unique = format!(
                "deccy-gui-history-conflict-{name}-{}-{}-{}",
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
            let node = "x".repeat(32);
            store::write_node(&root, &decision(&node, "node x")).expect("write node");
            Store { root, node }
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

    fn init(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            gpui::init(cx);
            gpui::component::init(cx);
            crate::theme::install(cx);
        });
    }

    macro_rules! mount {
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

    fn paint(cx: &mut gpui::VisualTestContext) {
        for _ in 0..3 {
            cx.update(|window, cx| {
                window.draw(cx).clear(cx);
            });
        }
    }

    fn painted_id_present(cx: &mut gpui::VisualTestContext, id: &str) -> bool {
        use gpui::test::TestWindowExt as _;
        cx.update(|window, _| window.try_find(id.to_string()).is_some())
    }

    fn model_with(state: ConflictState) -> Model {
        Model {
            root: PathBuf::from("/tmp/deccy-history-conflict-fixture"),
            vcs: Backend::Git,
            nodes: Default::default(),
            order: Vec::new(),
            edges: Vec::new(),
            ghosts: Default::default(),
            findings: Vec::new(),
            counts: Default::default(),
            conflicts: state,
        }
    }

    /// Focus `b` with an `r` anchor and cache `d1` (origin a) then `d2`
    /// (origin b) for one node.
    fn anchored_two_versions(
        view: &gpui::Entity<AppView>,
        cx: &mut gpui::VisualTestContext,
        node: &str,
    ) {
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
            view.history_mut()
                .apply_answer(request, layer("r", "a", node, ChangeKind::Changed, "d1"));
            view.history_mut()
                .apply_answer(request, layer("a", "b", node, ChangeKind::Changed, "d2"));
        });
    }

    #[gpui::test]
    fn versions_rail_names_origin_and_compares_with_focus_but_offers_no_take(
        cx: &mut gpui::TestAppContext,
    ) {
        init(cx);
        let store = Store::new("versions-origin");
        let node = store.node.clone();
        let (view, mut cx) = mount!(cx, store.path().to_path_buf());
        paint(&mut cx);

        assert!(
            view.read_with(cx, |view: &AppView, _| view.history_versions().is_none()),
            "no stack means no Versions rail to mislead"
        );
        assert!(!view.read_with(cx, |view: &AppView, _| {
            view.can_compare_history_version_with_focus(0)
        }));

        anchored_two_versions(&view, &mut cx, &node);
        view.update(cx, |view, cx| view.open_history_versions(&node, cx));
        let rail = view
            .read_with(cx, |view: &AppView, _| view.history_versions().cloned())
            .expect("opening a stack exposes the Versions rail");
        assert_eq!(rail.entries.len(), 2);

        for (index, entry) in rail.entries.iter().enumerate() {
            let label = rail
                .entry_label(index)
                .unwrap_or_else(|| panic!("entry {index} has a label"));
            assert!(
                label.contains(&entry.branch),
                "the label names the branch: {label}"
            );
            let revision = match &entry.revision {
                crate::history::RevisionId::Commit(id) => id.clone(),
                crate::history::RevisionId::WorkingTree => "working tree".to_string(),
            };
            assert!(
                label.contains(&crate::diff_view::short(&revision, 8)),
                "the label names the commit: {label}"
            );
            let origin = rail
                .introduced_in(index)
                .unwrap_or_else(|| panic!("entry {index} names its origin"));
            assert!(
                origin.starts_with("introduced in"),
                "the rail says which change introduced the version: {origin}"
            );
            assert!(origin.contains(&crate::diff_view::short(&revision, 8)));
        }
        assert_eq!(
            rail.introduced_in(99),
            None,
            "a missing entry gets no invented origin line"
        );

        let a_index = rail
            .entries
            .iter()
            .position(|entry| entry.revision == commit("a"))
            .expect("version a");
        let b_index = rail
            .entries
            .iter()
            .position(|entry| entry.revision == commit("b"))
            .expect("version b");
        assert!(
            view.read_with(cx, |view: &AppView, _| {
                view.can_compare_history_version_with_focus(a_index)
            }),
            "another version can be compared with the focus"
        );
        assert!(
            !view.read_with(cx, |view: &AppView, _| {
                view.can_compare_history_version_with_focus(b_index)
            }),
            "the focus version itself is not offered as a comparison"
        );

        view.update(cx, |view, cx| {
            view.compare_history_version_with_focus(a_index, cx)
        });
        let (open, sides, focus) = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                (
                    view.compare_open(),
                    view.diff
                        .as_ref()
                        .map(|diff| (diff.request.from.clone(), diff.request.to.clone())),
                    view.history().focus(),
                )
            })
        });
        assert!(open, "compare-with-focus opens the explicit Compare view");
        let (from, to) = sides.expect("Compare has a request");
        let sides = [from, to];
        assert!(
            sides.contains(&crate::diff_engine::DiffSide::Revision("a".into())),
            "Compare names the chosen version: {sides:?}"
        );
        assert!(
            sides.contains(&crate::diff_engine::DiffSide::Revision("b".into())),
            "Compare names the focus: {sides:?}"
        );
        assert_eq!(focus, commit("b"), "the history cursor does not move");
        assert!(
            !view.read_with(cx, |view: &AppView, _| view.can_take_conflict_version(0)),
            "a history stack is read-only: it offers no take version"
        );
    }

    #[gpui::test]
    fn conflict_stack_is_reachable_and_take_is_gated_to_conflict_context(
        cx: &mut gpui::TestAppContext,
    ) {
        init(cx);
        let store = Store::new("conflict-gating");
        let (view, mut cx) = mount!(cx, store.path().to_path_buf());
        paint(&mut cx);

        assert!(view.read_with(cx, |view: &AppView, _| view.conflict_stack().is_none()));
        assert!(!view.read_with(cx, |view: &AppView, _| {
            view.can_take_conflict_version(0)
        }));

        view.update(cx, |view, _| {
            view.conflict_view.open = true;
            view.conflict_view.selected = Some("notes.txt".to_string());
            view.conflict_view.document = Some(git_document());
        });
        let stack = view
            .read_with(cx, |view: &AppView, _| view.conflict_stack())
            .expect("a loaded conflict document exposes its stack");
        assert_eq!(
            stack.labels(),
            ["stage 1 (base)", "stage 2 (ours)", "stage 3 (theirs)"],
            "the conflict stack uses the VCS side labels"
        );
        let takeable = stack.takeable();
        assert_eq!(takeable, vec![1, 2]);
        assert!(
            view.read_with(cx, |view: &AppView, _| {
                view.can_take_conflict_version(takeable[0])
            }),
            "conflict mode with a loaded document offers take"
        );
        assert!(
            !view.read_with(cx, |view: &AppView, _| view.can_take_conflict_version(0)),
            "the base version is never takeable"
        );

        // Compare is its own read-only mode and wins over the conflict left slot.
        view.update(cx, |view, cx| view.open_compare(cx));
        assert!(view.read_with(cx, |view: &AppView, _| view.compare_open()));
        assert!(
            !view.read_with(cx, |view: &AppView, _| view.conflict_view.open),
            "Compare and conflict modes stay mutually exclusive"
        );
        assert!(!view.read_with(cx, |view: &AppView, _| {
            view.can_take_conflict_version(takeable[0])
        }));

        let attempted = view.update(cx, |view, cx| view.take_conflict_version(0, cx));
        assert!(!attempted, "take is refused outside conflict context");
        view.read_with(cx, |view: &AppView, _| {
            assert!(view.conflict_view.notice.is_none());
            assert!(view.conflict_view.error.is_none());
        });

        view.update(cx, |view, cx| view.close_compare(cx));
        assert!(view.read_with(cx, |view: &AppView, _| view.conflict_stack().is_none()));
    }

    #[gpui::test]
    fn resolving_a_conflict_clears_its_stack_and_updates_the_count(cx: &mut gpui::TestAppContext) {
        init(cx);
        let store = Store::new("conflict-reconcile");
        let (view, mut cx) = mount!(cx, store.path().to_path_buf());
        paint(&mut cx);

        let row = ConflictRow {
            path: "notes.txt".to_string(),
            role: ConflictRole::Record {
                id: "abc".to_string(),
            },
            side_count: Some(2),
        };
        let mut model = model_with(ConflictState::Ready(vec![row]));
        view.update(cx, |view, _| {
            view.conflict_view.open = true;
            view.conflict_view.selected = Some("notes.txt".to_string());
            view.conflict_view.document = Some(git_document());
        });
        assert_eq!(conflict_view::count(&model), 1);
        assert!(view.read_with(cx, |view: &AppView, _| view.conflict_stack().is_some()));

        model.conflicts = ConflictState::Clean;
        view.update(cx, |view, _| view.reconcile_conflicts_after_load(&model));

        assert_eq!(conflict_view::count(&model), 0, "the conflict count drops");
        view.read_with(cx, |view: &AppView, _| {
            assert!(view.conflict_view.open, "conflict mode stays open");
            assert!(view.conflict_view.selected.is_none());
            assert!(view.conflict_view.document.is_none());
            assert!(
                view.conflict_stack().is_none(),
                "the resolved path has no stack any more"
            );
            let notice = view
                .conflict_view
                .notice
                .as_deref()
                .expect("a resolved notice is recorded");
            assert!(notice.contains("resolved") && notice.contains("notes.txt"));
        });
    }

    #[gpui::test]
    fn typing_in_the_branch_filter_does_not_fire_history_shortcuts(
        cx: &mut gpui::TestAppContext,
    ) {
        init(cx);
        let store = Store::new("branch-typing");
        let (view, mut cx) = mount!(cx, store.path().to_path_buf());
        paint(&mut cx);

        cx.update(|window, app| {
            view.update(app, |view, cx| {
                view.toggle_history_branch_picker(window, cx);
            });
        });
        assert!(view.read_with(cx, |view: &AppView, _| {
            view.history().branch_picker_open()
        }));

        // Every one of these is a Stage D shortcut on the graph root; while the
        // branch filter owns the keyboard they must only type.
        cx.simulate_keystrokes("b");
        cx.simulate_keystrokes("l");
        cx.simulate_keystrokes("o");
        cx.run_until_parked();

        let (open, filter, shows_layers, shows_origins) = view.read_with(cx, |view: &AppView, cx| {
            (
                view.history().branch_picker_open(),
                view.branch_filter_input.read(cx).value().to_string(),
                view.history().shows_layers(),
                view.history().shows_origins(),
            )
        });
        assert!(open, "typing b must not close the branch picker");
        assert_eq!(filter, "blo", "the filter owns the typed characters");
        assert!(shows_layers, "typing l must not toggle layers");
        assert!(shows_origins, "typing o must not toggle origins");
    }

    #[gpui::test]
    fn history_panel_returns_after_leaving_compare_and_conflict(cx: &mut gpui::TestAppContext) {
        init(cx);
        let store = Store::new("history-returns");
        let (view, mut cx) = mount!(cx, store.path().to_path_buf());
        paint(&mut cx);
        assert!(
            painted_id_present(&mut cx, "history-panel"),
            "history is the persistent left panel"
        );

        view.update(cx, |view, cx| view.open_compare(cx));
        paint(&mut cx);
        assert!(
            !painted_id_present(&mut cx, "history-panel"),
            "Compare owns the left slot while it is open"
        );

        view.update(cx, |view, cx| view.close_compare(cx));
        paint(&mut cx);
        assert!(
            painted_id_present(&mut cx, "history-panel"),
            "history returns after leaving Compare"
        );

        view.update(cx, |view, cx| view.toggle_conflicts(cx));
        paint(&mut cx);
        assert!(
            !painted_id_present(&mut cx, "history-panel"),
            "conflict mode owns the left slot while it is open"
        );

        view.update(cx, |view, cx| view.toggle_conflicts(cx));
        paint(&mut cx);
        assert!(
            painted_id_present(&mut cx, "history-panel"),
            "history returns after leaving conflict mode"
        );
    }
}
