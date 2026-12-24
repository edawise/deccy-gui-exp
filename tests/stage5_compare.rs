//! Stage 5 red contract: Compare/conflict integration (structural part).
//!
//! The tests drive the real binary headlessly against the shared Stage 0 git
//! fixture and small generated git repositories, then inspect the emitted
//! element tree (keys, text and rects). They encode the Stage 5 structural
//! contract only:
//!
//! 1. Compare reuses the shared `vcs_graph` component (same `vcs-graph` rows
//!    and gutters as the history overlay) while keeping the existing Compare
//!    keys and side-selection interactions, with no replay controls.
//! 2. Conflict mode shares the overlay slot, closes/restores the history
//!    overlay, and its list + centre workspace stay contained and usable at
//!    both required viewports.
//! 3. A long-line text diff in Compare stays contained/clipped inside the
//!    centre viewer and the changelist stays inside the overlay at 900x600.
//! 4. Branch heads, if the shared component renders them in Compare, are
//!    non-destructive to replay selection; otherwise no branch-toggle or
//!    replay control is present.

mod common;
mod stage1b_support;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::Duration;

use common::{
    write_deccy_store, write_script, DecisionSpec, GitFixture, LayoutPolicy, Rect, TempDir,
    TreeElement, TreeSnapshot,
};
use serde_json::{json, Value};

const SIZE_LARGE: &str = "1440x900";
const SIZE_SMALL: &str = "900x600";
const WAIT_S: f64 = 4.0;
const TIMEOUT: Duration = Duration::from_secs(60);

const NODE_ID: &str = "zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz";

// ---------------------------------------------------------------------------
// Headless driver helpers
// ---------------------------------------------------------------------------

fn short(revision: &str) -> String {
    revision.chars().take(8).collect()
}

fn script_tree(
    scratch: &TempDir,
    store: &Path,
    name: &str,
    events: Vec<Value>,
    size: &str,
) -> String {
    let script = Value::Array(events).to_string();
    let script_path = write_script(scratch, &format!("{name}.script.json"), &script);
    let tree_path = scratch.file(&format!("{name}.tree.json"));
    let script_arg = script_path.to_str().expect("utf-8 script path").to_string();
    let extra = ["--script", script_arg.as_str()];
    stage1b_support::gui_tree_bounded(&tree_path, store, size, &extra, TIMEOUT)
}

fn scene_script_tree(
    scratch: &TempDir,
    store: &Path,
    name: &str,
    scene: &str,
    events: Vec<Value>,
    size: &str,
) -> String {
    let script = Value::Array(events).to_string();
    let script_path = write_script(scratch, &format!("{name}.script.json"), &script);
    let tree_path = scratch.file(&format!("{name}.tree.json"));
    let script_arg = script_path.to_str().expect("utf-8 script path").to_string();
    let extra = ["--scene", scene, "--script", script_arg.as_str()];
    stage1b_support::gui_tree_bounded(&tree_path, store, size, &extra, TIMEOUT)
}

fn snapshot(tree: &str) -> TreeSnapshot {
    TreeSnapshot::parse(tree)
}

fn keys(s: &TreeSnapshot) -> Vec<String> {
    s.elements
        .iter()
        .filter_map(|element| element.key.clone())
        .collect()
}

fn keys_with_prefix(s: &TreeSnapshot, prefix: &str) -> Vec<String> {
    keys(s)
        .into_iter()
        .filter(|key| key.starts_with(prefix))
        .collect()
}

fn element<'a>(s: &'a TreeSnapshot, key: &str) -> &'a TreeElement {
    s.element_by_key(key)
        .unwrap_or_else(|| panic!("expected keyed element {key:?}\ntree keys: {:?}", keys(s)))
}

fn assert_key(s: &TreeSnapshot, key: &str) -> TreeElement {
    element(s, key).clone()
}

fn assert_no_key(s: &TreeSnapshot, key: &str) {
    assert!(
        s.element_by_key(key).is_none(),
        "did not expect keyed element {key:?}\nkeys: {:?}",
        keys(s)
    );
}

fn assert_no_keys_with_prefix(s: &TreeSnapshot, prefix: &str) {
    let found = keys_with_prefix(s, prefix);
    assert!(
        found.is_empty(),
        "did not expect keys with prefix {prefix:?}, found {found:?}"
    );
}

fn texts_under_key(s: &TreeSnapshot, key: &str) -> Vec<String> {
    let Some(element) = s.element_by_key(key) else {
        return Vec::new();
    };
    let prefix = format!("{}/", element.path);
    let mut out = Vec::new();
    if let Some(text) = &element.text {
        out.push(text.clone());
    }
    for child in &s.elements {
        if child.path.starts_with(&prefix) {
            if let Some(text) = &child.text {
                out.push(text.clone());
            }
        }
    }
    out
}

fn joined_texts(s: &TreeSnapshot) -> String {
    s.elements
        .iter()
        .filter_map(|element| element.text.clone())
        .collect::<Vec<_>>()
        .join("\n")
}

fn center_y(rect: &Rect) -> f32 {
    rect.y + rect.h * 0.5
}

fn row_tolerance(row: &Rect) -> f32 {
    (row.h * 0.75).max(6.0)
}

fn assert_aligned_with_row(s: &TreeSnapshot, marker_key: &str, row_key: &str) {
    let marker = element(s, marker_key).rect;
    let row = element(s, row_key).rect;
    let delta = (center_y(&marker) - center_y(&row)).abs();
    assert!(
        delta <= row_tolerance(&row),
        "{marker_key:?} must sit on {row_key:?}: marker center y {} vs row center y {} \
         (marker {:?}, row {:?}, tolerance {})",
        center_y(&marker),
        center_y(&row),
        marker,
        row,
        row_tolerance(&row)
    );
}

fn assert_no_replay_controls(s: &TreeSnapshot) {
    for prefix in ["replay-handle-", "replay-base-", "replay-track-"] {
        assert_no_keys_with_prefix(s, prefix);
    }
}

fn open_compare_events(fixture: &GitFixture) -> Vec<Value> {
    vec![
        json!({"t": 0.1, "type": "key", "name": "d"}),
        json!({
            "t": 0.2,
            "type": "move",
            "key": format!("diff-history-row-{}", short(&fixture.base_commit)),
            "wait_s": WAIT_S
        }),
        json!({"t": 0.3, "type": "move", "key": "diff-mode", "wait_s": 0.5}),
    ]
}

// ---------------------------------------------------------------------------
// 1. Compare reuses the shared VCS graph component
// ---------------------------------------------------------------------------

#[test]
fn compare_scene_reuses_vcs_graph_with_all_branches_and_worktree_row() {
    let fixture = GitFixture::new();
    let scratch = TempDir::new("stage5-compare-graph");

    let events = vec![
        json!({
            "t": 0.1,
            "type": "move",
            "key": format!("diff-history-row-{}", short(&fixture.base_commit)),
            "wait_s": WAIT_S
        }),
        json!({"t": 0.2, "type": "move", "key": "diff-mode", "wait_s": 0.5}),
    ];
    let tree = scene_script_tree(
        &scratch,
        fixture.root(),
        "compare-graph",
        "compare",
        events,
        SIZE_LARGE,
    );
    let snap = snapshot(&tree);

    assert_key(&snap, "diff-mode");
    assert_no_key(&snap, "history-overlay");
    assert_no_key(&snap, "conflict-mode");
    assert_key(&snap, "vcs-graph");
    assert_no_replay_controls(&snap);

    let overlay = assert_key(&snap, "diff-mode").rect;
    assert!(
        overlay.w > 200.0 && overlay.h > 200.0,
        "Compare overlay must be usable: {overlay:?}"
    );
    let graph = assert_key(&snap, "vcs-graph").rect;
    assert!(
        overlay.contains(&graph, 2.0),
        "vcs-graph {graph:?} must live inside diff-mode {overlay:?}"
    );

    // The pinned working-tree row stays pinned above the commit rows and is
    // represented through the shared component as well as the legacy key.
    let working = assert_key(&snap, "diff-history-working-tree");
    assert!(
        working.rect.w > 0.0 && working.rect.h > 0.0,
        "diff-history-working-tree must render: {:?}",
        working.rect
    );
    let worktree_row = assert_key(&snap, "vcs-worktree-row");
    assert!(
        worktree_row.rect.w > 0.0 && worktree_row.rect.h > 0.0,
        "shared vcs-worktree-row must render in Compare: {:?}",
        worktree_row.rect
    );
    let worktree_text = texts_under_key(&snap, "vcs-worktree-row")
        .join(" ")
        .to_lowercase();
    assert!(
        worktree_text.contains("working"),
        "vcs-worktree-row must name the working tree, got {worktree_text:?}"
    );
    let worktree_gutter = assert_key(&snap, "vcs-gutter-worktree");
    assert!(
        worktree_gutter.rect.w > 0.0 && worktree_gutter.rect.h > 0.0,
        "shared worktree gutter must render in Compare: {:?}",
        worktree_gutter.rect
    );

    // Every commit from every branch (main, feature, other) is listed with
    // shared lane gutter + row keys and with visible id and subject text.
    let commits: Vec<(String, String)> = fixture
        .git(&["log", "--all", "--format=%H%x09%s"])
        .lines()
        .filter_map(|line| line.split_once('\t'))
        .map(|(commit, subject)| (commit.to_string(), subject.to_string()))
        .collect();
    assert_eq!(commits.len(), 6, "fixture must have six commits across branches");

    for (commit, subject) in &commits {
        let commit_short = short(commit);
        let row_key = format!("vcs-row-{commit_short}");
        let gutter_key = format!("vcs-gutter-{commit_short}");
        let legacy_key = format!("diff-history-row-{commit_short}");

        let row = assert_key(&snap, &row_key);
        assert!(
            row.rect.w > 0.0 && row.rect.h > 0.0,
            "{row_key:?} must have a visible rect: {:?}",
            row.rect
        );
        assert!(
            center_y(&row.rect) > center_y(&worktree_row.rect),
            "working-tree row must stay pinned above {row_key:?}: worktree {:?}, row {:?}",
            worktree_row.rect,
            row.rect
        );
        let row_text = texts_under_key(&snap, &row_key).join(" ");
        assert!(
            row_text.to_lowercase().contains(&commit_short.to_lowercase()),
            "{row_key:?} must show its short id {commit_short:?}, got {row_text:?}"
        );
        assert!(
            row_text.contains(subject),
            "{row_key:?} must show commit subject {subject:?}, got {row_text:?}"
        );

        let legacy = assert_key(&snap, &legacy_key);
        assert!(
            legacy.rect.w > 0.0 && legacy.rect.h > 0.0,
            "legacy {legacy_key:?} press target must remain in Compare"
        );

        let gutter = assert_key(&snap, &gutter_key);
        assert!(
            gutter.rect.w > 0.0 && gutter.rect.h > 0.0,
            "{gutter_key:?} must paint a lane gutter: {:?}",
            gutter.rect
        );
        assert!(
            overlay.contains(&gutter.rect, 2.0),
            "{gutter_key:?} {gutter:?} must stay inside the Compare overlay {overlay:?}"
        );
    }

    // Existing Compare controls and changelist keys remain.
    for key in [
        "diff-side-from",
        "diff-side-to",
        "diff-swap",
        "diff-refresh",
        "diff-close",
        "diff-changelist",
    ] {
        assert_key(&snap, key);
    }
}

#[test]
fn compare_rows_keep_side_selection_swap_and_changelist_marks() {
    let fixture = GitFixture::new();
    let scratch = TempDir::new("stage5-compare-sides");
    let base = short(&fixture.base_commit);
    let feature = short(&fixture.feature_commit);
    let c_id = fixture.id("C").to_string();
    let h_id = fixture.id("H").to_string();

    // Select base -> feature through the legacy row targets.
    let events = vec![
        json!({"t": 0.1, "type": "key", "name": "d"}),
        json!({"t": 0.2, "type": "move", "key": "diff-mode", "wait_s": WAIT_S}),
        json!({"t": 0.3, "type": "tap", "key": "diff-side-from", "wait_s": 0.5}),
        json!({"t": 0.4, "type": "tap", "key": format!("diff-history-row-{base}"), "wait_s": WAIT_S}),
        json!({"t": 0.5, "type": "tap", "key": "diff-side-to", "wait_s": 0.5}),
        json!({"t": 0.6, "type": "tap", "key": format!("diff-history-row-{feature}"), "wait_s": WAIT_S}),
        json!({"t": 0.7, "type": "move", "key": format!("diff-mark-changed-{c_id}"), "wait_s": WAIT_S}),
    ];
    let tree = script_tree(&scratch, fixture.root(), "sides", events, SIZE_LARGE);
    let snap = snapshot(&tree);

    let from_text = texts_under_key(&snap, "diff-side-from").join(" ");
    let to_text = texts_under_key(&snap, "diff-side-to").join(" ");
    assert!(
        from_text.contains(&base),
        "From side must relabel to base commit {base:?}, got {from_text:?}"
    );
    assert!(
        to_text.contains(&feature),
        "To side must relabel to feature commit {feature:?}, got {to_text:?}"
    );

    assert_key(&snap, &format!("diff-mark-changed-{c_id}"));
    assert_key(&snap, &format!("diff-mark-added-{h_id}"));
    assert_key(&snap, "diff-section-added");
    assert_key(&snap, "diff-section-changed");
    assert_key(&snap, "diff-counts");
    assert_no_replay_controls(&snap);

    // Swap reverses the sides and flips added into removed.
    let swap_events = vec![
        json!({"t": 0.1, "type": "key", "name": "d"}),
        json!({"t": 0.2, "type": "move", "key": "diff-mode", "wait_s": WAIT_S}),
        json!({"t": 0.3, "type": "tap", "key": "diff-side-from", "wait_s": 0.5}),
        json!({"t": 0.4, "type": "tap", "key": format!("diff-history-row-{base}"), "wait_s": WAIT_S}),
        json!({"t": 0.5, "type": "tap", "key": "diff-side-to", "wait_s": 0.5}),
        json!({"t": 0.6, "type": "tap", "key": format!("diff-history-row-{feature}"), "wait_s": WAIT_S}),
        json!({"t": 0.7, "type": "tap", "key": "diff-swap", "wait_s": WAIT_S}),
        json!({"t": 0.8, "type": "move", "key": "diff-counts", "wait_s": WAIT_S}),
    ];
    let swapped = snapshot(&script_tree(
        &scratch,
        fixture.root(),
        "swapped",
        swap_events,
        SIZE_LARGE,
    ));
    let from_after = texts_under_key(&swapped, "diff-side-from").join(" ");
    let to_after = texts_under_key(&swapped, "diff-side-to").join(" ");
    assert!(
        from_after.contains(&feature),
        "after swap From must name feature {feature:?}, got {from_after:?}"
    );
    assert!(
        to_after.contains(&base),
        "after swap To must name base {base:?}, got {to_after:?}"
    );
    assert_key(&swapped, &format!("diff-mark-removed-{h_id}"));
    assert_key(&swapped, &format!("diff-mark-changed-{c_id}"));
    assert_no_key(&swapped, &format!("diff-mark-added-{h_id}"));
    assert_no_replay_controls(&swapped);
}

#[test]
fn compare_refresh_and_close_controls_work_and_close_restores_history() {
    let fixture = GitFixture::new();
    let scratch = TempDir::new("stage5-compare-controls");

    let refreshed = snapshot(&script_tree(
        &scratch,
        fixture.root(),
        "refreshed",
        vec![
            json!({"t": 0.1, "type": "key", "name": "d"}),
            json!({"t": 0.2, "type": "move", "key": "diff-mode", "wait_s": WAIT_S}),
            json!({"t": 0.3, "type": "tap", "key": "diff-refresh", "wait_s": WAIT_S}),
            json!({"t": 0.4, "type": "move", "key": "diff-counts", "wait_s": WAIT_S}),
        ],
        SIZE_LARGE,
    ));
    assert_key(&refreshed, "diff-mode");
    assert_key(&refreshed, "vcs-graph");

    let closed = snapshot(&script_tree(
        &scratch,
        fixture.root(),
        "closed",
        vec![
            json!({"t": 0.1, "type": "key", "name": "d"}),
            json!({"t": 0.2, "type": "move", "key": "diff-mode", "wait_s": WAIT_S}),
            json!({"t": 0.3, "type": "tap", "key": "diff-close", "wait_s": 1.0}),
            json!({"t": 0.4, "type": "move", "key": "history-overlay", "wait_s": WAIT_S}),
        ],
        SIZE_LARGE,
    ));
    assert_no_key(&closed, "diff-mode");
    assert_no_key(&closed, "conflict-mode");
    assert_key(&closed, "history-overlay");
}

#[test]
fn compare_rows_select_sides_without_mutating_replay_selection_or_focus() {
    let fixture = GitFixture::new();
    let scratch = TempDir::new("stage5-compare-replay");

    let tree = script_tree(
        &scratch,
        fixture.root(),
        "compare-replay-isolation",
        vec![
            json!({"t": 0.1, "type": "key", "name": "d"}),
            json!({"t": 0.2, "type": "move", "key": "diff-mode", "wait_s": WAIT_S}),
            json!({"t": 0.3, "type": "tap", "key": format!("diff-history-row-{}", short(&fixture.feature_commit)), "wait_s": WAIT_S}),
            json!({"t": 0.4, "type": "tap", "key": format!("diff-history-row-{}", short(&fixture.other_commit)), "wait_s": WAIT_S}),
            json!({"t": 0.5, "type": "key", "name": "d"}),
            json!({"t": 0.6, "type": "move", "key": "history-overlay", "wait_s": WAIT_S}),
        ],
        SIZE_LARGE,
    );
    let snap = snapshot(&tree);
    assert_key(&snap, "history-overlay");
    assert_no_key(&snap, "diff-mode");

    // Default replay selection/focus is untouched by Compare side clicks: only
    // main is selected, focused at the working tree, base at the fork/root.
    assert_key(&snap, "replay-handle-main");
    assert_no_key(&snap, "replay-handle-feature");
    assert_no_key(&snap, "replay-handle-other");
    assert_key(&snap, "replay-base-main");
    assert_aligned_with_row(&snap, "replay-handle-main", "vcs-worktree-row");
    assert_aligned_with_row(
        &snap,
        "replay-base-main",
        &format!("vcs-row-{}", short(&fixture.base_commit)),
    );
}

#[test]
fn shared_vcs_graph_source_is_used_by_history_overlay_and_compare() {
    let history = include_str!("../src/ui/history_overlay.rs");
    let compare = include_str!("../src/ui/diff_pane.rs");
    let graph = include_str!("../src/ui/vcs_graph.rs");

    assert!(
        graph.contains("row_gutter_shape"),
        "vcs_graph.rs must own the shared row gutter painter"
    );
    assert!(
        history.contains("vcs_graph"),
        "history_overlay.rs must use the shared vcs_graph module"
    );
    assert!(
        compare.contains("vcs_graph"),
        "Compare diff_pane.rs must reuse the shared vcs_graph component \
         instead of maintaining its own revision list/lane painting"
    );
}

// ---------------------------------------------------------------------------
// 4. Branch heads / markers in Compare (conditional on implementation choice)
// ---------------------------------------------------------------------------

#[test]
fn compare_branch_heads_if_present_are_non_destructive_to_replay() {
    let fixture = GitFixture::new();
    let scratch = TempDir::new("stage5-compare-heads");

    let base_tree = script_tree(
        &scratch,
        fixture.root(),
        "compare-heads-base",
        open_compare_events(&fixture),
        SIZE_LARGE,
    );
    let base_snap = snapshot(&base_tree);
    assert_no_replay_controls(&base_snap);

    let branch_keys = keys_with_prefix(&base_snap, "vcs-branch-");
    if branch_keys.is_empty() {
        // Implementation choice: branch heads are hidden in Compare. Then no
        // branch-toggle key and no replay slider may appear.
        assert_no_keys_with_prefix(&base_snap, "vcs-branch-");
        assert_no_replay_controls(&base_snap);
        return;
    }

    // Branch heads are rendered: pressing one must not toggle the replay
    // selection, and Compare must still show no replay sliders.
    let target = branch_keys
        .iter()
        .find(|key| key.ends_with("feature"))
        .cloned()
        .unwrap_or_else(|| branch_keys[0].clone());
    let clicked = snapshot(&script_tree(
        &scratch,
        fixture.root(),
        "compare-heads-click",
        vec![
            json!({"t": 0.1, "type": "key", "name": "d"}),
            json!({"t": 0.2, "type": "move", "key": "diff-mode", "wait_s": WAIT_S}),
            json!({"t": 0.3, "type": "tap", "key": target, "wait_s": 1.0}),
            json!({"t": 0.4, "type": "move", "key": "diff-mode", "wait_s": 1.0}),
        ],
        SIZE_LARGE,
    ));
    assert_no_replay_controls(&clicked);

    let closed = snapshot(&script_tree(
        &scratch,
        fixture.root(),
        "compare-heads-closed",
        vec![
            json!({"t": 0.1, "type": "key", "name": "d"}),
            json!({"t": 0.2, "type": "move", "key": "diff-mode", "wait_s": WAIT_S}),
            json!({"t": 0.3, "type": "tap", "key": target, "wait_s": 1.0}),
            json!({"t": 0.4, "type": "key", "name": "d"}),
            json!({"t": 0.5, "type": "move", "key": "history-overlay", "wait_s": WAIT_S}),
        ],
        SIZE_LARGE,
    ));
    assert_key(&closed, "replay-handle-main");
    assert_aligned_with_row(&closed, "replay-handle-main", "vcs-worktree-row");
    assert_no_key(&closed, "replay-handle-feature");
    assert_no_key(&closed, "replay-handle-other");
}

// ---------------------------------------------------------------------------
// Layout helpers for region containment
// ---------------------------------------------------------------------------

fn window_rect(s: &TreeSnapshot) -> Rect {
    Rect {
        x: 0.0,
        y: 0.0,
        w: s.viewport.0,
        h: s.viewport.1,
    }
}

/// Whether `path` is clipped by a clipping container at or below `root_path`.
/// Outer shell clipping (e.g. the centre wrapper) must not hide overflow inside
/// the region under test.
fn clipped_inside_region(s: &TreeSnapshot, path: &str, root_path: &str) -> bool {
    let prefix = format!("{root_path}/");
    let mut current = path;
    while let Some((parent, _)) = current.rsplit_once('/') {
        if parent != root_path && !parent.starts_with(&prefix) {
            break;
        }
        if s.element_by_path(parent).is_some_and(|element| element.clips) {
            return true;
        }
        current = parent;
    }
    false
}

fn assert_region_contained(s: &TreeSnapshot, root_key: &str, context: &str) {
    let root = element(s, root_key);
    let window = window_rect(s);
    assert!(
        window.contains(&root.rect, 0.5),
        "{context}: {root_key:?} rect {:?} is outside viewport {:?}",
        root.rect,
        s.viewport
    );
    let prefix = format!("{}/", root.path);
    for child in &s.elements {
        if child.path != root.path && !child.path.starts_with(&prefix) {
            continue;
        }
        if child.path != root.path && clipped_inside_region(s, &child.path, &root.path) {
            continue;
        }
        assert!(
            window.contains(&child.rect, 0.5),
            "{context}: {} ({:?}) rect {:?} is outside viewport {:?}",
            child.path,
            child.key,
            child.rect,
            s.viewport
        );
        if let Some(parent) = s.parent_of(child) {
            assert!(
                parent.rect.contains(&child.rect, 0.5),
                "{context}: {} ({:?}) rect {:?} is outside parent {} ({:?}) rect {:?}",
                child.path,
                child.key,
                child.rect,
                parent.path,
                parent.key,
                parent.rect
            );
        }
    }
}

fn assert_clipped_or_inside(
    s: &TreeSnapshot,
    element: &TreeElement,
    region: Rect,
    context: &str,
) {
    let window = window_rect(s);
    if region.contains(&element.rect, 1.5) || window.contains(&element.rect, 1.5) {
        return;
    }
    let mut current = element.path.as_str();
    while let Some((parent, _)) = current.rsplit_once('/') {
        if let Some(ancestor) = s.element_by_path(parent) {
            if ancestor.clips
                && window.contains(&ancestor.rect, 1.5)
                && region.contains(&ancestor.rect, 1.5)
            {
                return;
            }
        }
        current = parent;
    }
    panic!(
        "{context}: long-line element {} rect {:?} overflows region {:?} without an inside \
         clipping/scroll ancestor",
        element.path, element.rect, region
    );
}

// ---------------------------------------------------------------------------
// Fixture helpers (generated conflict repo and long-line repo)
// ---------------------------------------------------------------------------

fn git_output(root: &Path, args: &[&str]) -> Output {
    Command::new("git")
        .current_dir(root)
        .args(args)
        .output()
        .unwrap_or_else(|error| panic!("run git {args:?}: {error}"))
}

fn git_in(root: &Path, args: &[&str]) -> String {
    let out = git_output(root, args);
    assert!(
        out.status.success(),
        "git {args:?} failed in {}:\nstdout: {}\nstderr: {}",
        root.display(),
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn git_init_store(root: &Path) {
    git_in(root, &["init", "-q", "-b", "main"]);
    git_in(root, &["config", "user.name", "stage5 fixture"]);
    git_in(root, &["config", "user.email", "stage5@example.com"]);
    git_in(root, &["config", "commit.gpgsign", "false"]);
}

fn base_store(root: &Path, rationale: &str) {
    write_deccy_store(
        root,
        &[DecisionSpec {
            id: NODE_ID.to_string(),
            kind_type: "text".to_string(),
            title: "stage5 fixture decision".to_string(),
            rationale: rationale.to_string(),
            claim_path: "f.txt".to_string(),
            claim_content: "base\n".to_string(),
        }],
        &[],
    );
}

fn conflict_repo(label: &str) -> (TempDir, PathBuf) {
    let temp = TempDir::new(label);
    let root = temp.path().to_path_buf();
    base_store(&root, "// conflict decision\n");
    git_init_store(&root);
    git_in(&root, &["add", "-A"]);
    git_in(&root, &["commit", "-qm", "base"]);

    git_in(&root, &["checkout", "-q", "-b", "side"]);
    fs::write(root.join("f.txt"), b"theirs\n").expect("write side file");
    git_in(&root, &["add", "-A"]);
    git_in(&root, &["commit", "-qm", "side change"]);

    git_in(&root, &["checkout", "-q", "main"]);
    fs::write(root.join("f.txt"), b"ours\n").expect("write main file");
    git_in(&root, &["add", "-A"]);
    git_in(&root, &["commit", "-qm", "main change"]);

    let merge = git_output(&root, &["merge", "side"]);
    assert!(
        !merge.status.success(),
        "the fixture merge must conflict:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&merge.stdout),
        String::from_utf8_lossy(&merge.stderr)
    );
    (temp, root)
}

fn long_line_repo(label: &str) -> (TempDir, PathBuf) {
    let temp = TempDir::new(label);
    let root = temp.path().to_path_buf();
    base_store(&root, "short rationale\n");
    git_init_store(&root);
    git_in(&root, &["add", "-A"]);
    git_in(&root, &["commit", "-qm", "base"]);

    let long_rationale = format!(
        "LONG_LINE_START {} LONG_LINE_END\n",
        "abcdefghijklmnopqrstuvwxyz0123456789".repeat(120)
    );
    fs::write(
        root.join(format!(".deccy/rationale/{NODE_ID}.md")),
        long_rationale.as_bytes(),
    )
    .expect("write long rationale");
    git_in(&root, &["add", "-A"]);
    git_in(&root, &["commit", "-qm", "long rationale line"]);
    (temp, root)
}

// ---------------------------------------------------------------------------
// 2. Conflict mode integration in the shared overlay slot
// ---------------------------------------------------------------------------

fn conflict_workspace_events() -> Vec<Value> {
    vec![
        json!({"t": 0.1, "type": "key", "name": "c"}),
        json!({"t": 0.2, "type": "move", "key": "conflict-mode", "wait_s": WAIT_S}),
        json!({"t": 0.3, "type": "tap", "key": "conflict-row-f.txt", "wait_s": WAIT_S}),
        // Headless script frames advance on simulated time; give the
        // background conflict-document load enough frames to land before the
        // final tree capture instead of racing a 0.1 s window.
        json!({"t": 2.0, "type": "mark", "name": "end"}),
    ]
}

#[test]
fn conflict_list_overlay_and_workspace_stay_contained_at_both_viewports() {
    let (temp, root) = conflict_repo("stage5-conflict-layout");
    let scratch = TempDir::new("stage5-conflict-scratch");

    for size in [SIZE_LARGE, SIZE_SMALL] {
        let tree = script_tree(
            &scratch,
            &root,
            &format!("conflict-{size}"),
            conflict_workspace_events(),
            size,
        );
        let snap = snapshot(&tree);

        assert_key(&snap, "conflict-mode");
        assert_no_key(&snap, "history-overlay");
        assert_no_key(&snap, "diff-mode");
        assert_key(&snap, "conflict-list");
        assert_key(&snap, "conflict-row-f.txt");
        assert_key(&snap, "conflict-document");
        assert_key(&snap, "conflict-workspace-header");
        assert_key(&snap, "conflict-workspace-body");
        assert_key(&snap, "conflict-side-0");
        assert_key(&snap, "conflict-take-side-0");
        assert_key(&snap, "conflict-region-0");
        assert_key(&snap, "conflict-open-editor");
        assert_key(&snap, "conflict-mark-resolved");
        assert_key(&snap, "conflict-workspace-close");
        assert_key(&snap, "conflict-close");

        let overlay = assert_key(&snap, "conflict-mode");
        let workspace = assert_key(&snap, "conflict-document");
        assert!(
            overlay.rect.w > 180.0 && overlay.rect.h > 150.0,
            "{size}: conflict overlay must be usable: {:?}",
            overlay.rect
        );
        assert!(
            workspace.rect.w > 100.0 && workspace.rect.h > 200.0,
            "{size}: conflict workspace must remain usable beside the overlay: {:?}",
            workspace.rect
        );

        // Strict-ish containment for both the conflict list overlay and the
        // centre workspace (scroll/clipped content is exempt as in
        // LayoutPolicy::strict, but outer shell clipping does not mask bugs).
        assert_region_contained(&snap, "conflict-mode", &format!("{size} conflict overlay"));
        assert_region_contained(&snap, "conflict-document", &format!("{size} conflict workspace"));

        // Header and actions must remain readable/clickable inside the
        // workspace and the window, with nonzero size and no overlap.
        let header = assert_key(&snap, "conflict-workspace-header");
        assert!(
            header.rect.h >= 20.0,
            "{size}: conflict header must be readable, got {:?}",
            header.rect
        );
        for key in [
            "conflict-open-editor",
            "conflict-mark-resolved",
            "conflict-workspace-close",
        ] {
            let action = assert_key(&snap, key);
            assert!(
                action.rect.w >= 12.0 && action.rect.h >= 14.0,
                "{size}: {key:?} must have a readable/clickable rect, got {:?}",
                action.rect
            );
            assert!(
                workspace.rect.contains(&action.rect, 1.0),
                "{size}: {key:?} {:?} must stay inside conflict-document {:?}",
                action.rect,
                workspace.rect
            );
            snap.assert_key_in_window(key, 0.5);
        }
        snap.assert_keys_no_overlap(
            &[
                "conflict-open-editor",
                "conflict-mark-resolved",
                "conflict-workspace-close",
            ],
            0.5,
        );

        // The list row stays visible inside the overlay at both sizes.
        let row = assert_key(&snap, "conflict-row-f.txt");
        assert!(
            overlay.rect.contains(&row.rect, 2.0),
            "{size}: conflict row {:?} must stay inside the overlay {:?}",
            row.rect,
            overlay.rect
        );

        // Also validate the region with the shared strict-ish policy layout
        // helper, skipping only the known pre-3B drawer-toggle exemption and
        // the outer shell wrappers that clip the region.
        let mut policy = LayoutPolicy::strict();
        policy.skip_key_prefixes = vec!["drawer-toggle".into()];
        let violations = snap.violations(&policy);
        for violation in &violations {
            let path = &violation.path;
            let in_conflict_region = path.contains("conflict-mode")
                || path.contains("conflict-document")
                || violation.key.as_deref().is_some_and(|key| {
                    key.starts_with("conflict-")
                });
            assert!(
                !in_conflict_region,
                "{size}: conflict region violates layout policy: {violation}"
            );
        }
    }
    drop(temp);
}

#[test]
fn compare_then_conflict_switch_overlay_slot_and_close_restores_history() {
    let fixture = GitFixture::new();
    let scratch = TempDir::new("stage5-conflict-slot");

    let mid = snapshot(&script_tree(
        &scratch,
        fixture.root(),
        "compare-to-conflict",
        vec![
            json!({"t": 0.1, "type": "key", "name": "d"}),
            json!({"t": 0.2, "type": "move", "key": "diff-mode", "wait_s": WAIT_S}),
            json!({"t": 0.3, "type": "key", "name": "c"}),
            json!({"t": 0.4, "type": "move", "key": "conflict-mode", "wait_s": WAIT_S}),
        ],
        SIZE_LARGE,
    ));
    assert_key(&mid, "conflict-mode");
    assert_no_key(&mid, "diff-mode");
    assert_no_key(&mid, "history-overlay");
    assert_key(&mid, "conflict-close");

    let closed = snapshot(&script_tree(
        &scratch,
        fixture.root(),
        "conflict-closed",
        vec![
            json!({"t": 0.1, "type": "key", "name": "c"}),
            json!({"t": 0.2, "type": "move", "key": "conflict-mode", "wait_s": WAIT_S}),
            json!({"t": 0.3, "type": "tap", "key": "conflict-close", "wait_s": 1.0}),
            json!({"t": 0.4, "type": "move", "key": "history-overlay", "wait_s": WAIT_S}),
        ],
        SIZE_LARGE,
    ));
    assert_no_key(&closed, "conflict-mode");
    assert_no_key(&closed, "diff-mode");
    assert_key(&closed, "history-overlay");
}

#[test]
fn conflict_escape_closes_workspace_before_mode_and_c_restores_history() {
    let (temp, root) = conflict_repo("stage5-conflict-escape");
    let scratch = TempDir::new("stage5-conflict-escape-scratch");

    let workspace_closed = snapshot(&script_tree(
        &scratch,
        &root,
        "conflict-escape-workspace",
        vec![
            json!({"t": 0.1, "type": "key", "name": "c"}),
            json!({"t": 0.2, "type": "move", "key": "conflict-mode", "wait_s": WAIT_S}),
            json!({"t": 0.3, "type": "tap", "key": "conflict-row-f.txt", "wait_s": WAIT_S}),
            json!({"t": 0.4, "type": "key", "name": "Escape"}),
            json!({"t": 0.5, "type": "move", "key": "conflict-mode", "wait_s": 1.0}),
        ],
        SIZE_LARGE,
    ));
    assert_key(&workspace_closed, "conflict-mode");
    assert_no_key(&workspace_closed, "conflict-side-0");
    assert!(
        joined_texts(&workspace_closed)
            .to_lowercase()
            .contains("select a conflict"),
        "Escape must clear the open conflict workspace back to the list prompt"
    );

    let mode_closed = snapshot(&script_tree(
        &scratch,
        &root,
        "conflict-escape-mode",
        vec![
            json!({"t": 0.1, "type": "key", "name": "c"}),
            json!({"t": 0.2, "type": "move", "key": "conflict-mode", "wait_s": WAIT_S}),
            json!({"t": 0.3, "type": "tap", "key": "conflict-row-f.txt", "wait_s": WAIT_S}),
            json!({"t": 0.4, "type": "key", "name": "Escape"}),
            json!({"t": 0.5, "type": "key", "name": "c"}),
            json!({"t": 0.6, "type": "move", "key": "history-overlay", "wait_s": WAIT_S}),
        ],
        SIZE_LARGE,
    ));
    assert_no_key(&mode_closed, "conflict-mode");
    assert_key(&mode_closed, "history-overlay");
    drop(temp);
}

// ---------------------------------------------------------------------------
// 3. Long-line text diff / changelist alignment at 900x600
// ---------------------------------------------------------------------------

#[test]
fn long_line_compare_text_viewer_and_changelist_stay_contained_at_small_size() {
    let (_temp, root) = long_line_repo("stage5-long-line");
    let scratch = TempDir::new("stage5-long-line-scratch");

    let events = vec![
        json!({"t": 0.1, "type": "move", "key": "diff-mode", "wait_s": WAIT_S}),
        json!({"t": 0.2, "type": "tap", "key": format!("diff-mark-changed-{NODE_ID}"), "wait_s": WAIT_S}),
        json!({"t": 0.3, "type": "tap", "key": format!("diff-fact-rationale-{NODE_ID}"), "wait_s": WAIT_S}),
        json!({"t": 0.4, "type": "move", "key": "diff-text-pane", "wait_s": 1.0}),
    ];
    let tree = scene_script_tree(
        &scratch,
        &root,
        "long-line-viewer",
        "compare",
        events,
        SIZE_SMALL,
    );
    let snap = snapshot(&tree);

    assert_key(&snap, "diff-mode");
    assert_key(&snap, "diff-changelist");
    assert_key(&snap, "diff-text-pane");
    assert_key(&snap, "diff-text-wrap");
    assert_key(&snap, "diff-text-close");

    let pane = assert_key(&snap, "diff-text-pane");
    let changelist = assert_key(&snap, "diff-changelist");
    let overlay = assert_key(&snap, "diff-mode");
    assert!(
        overlay.rect.contains(&changelist.rect, 1.0),
        "diff-changelist {:?} must stay inside diff-mode overlay {:?}",
        changelist.rect,
        overlay.rect
    );

    // Header close/wrap controls exist with visible rects inside the pane.
    for key in ["diff-text-wrap", "diff-text-close"] {
        let action = assert_key(&snap, key);
        assert!(
            action.rect.w >= 8.0 && action.rect.h >= 8.0,
            "{key:?} must be visible/clickable at 900x600: {:?}",
            action.rect
        );
        assert!(
            pane.rect.contains(&action.rect, 1.0),
            "{key:?} {:?} must stay inside diff-text-pane {:?}",
            action.rect,
            pane.rect
        );
        snap.assert_key_in_window(key, 0.5);
        snap.assert_key_inside_parent(key, 0.5);
    }

    assert_region_contained(&snap, "diff-mode", "900x600 compare overlay/changelist");
    assert_region_contained(&snap, "diff-text-pane", "900x600 compare text viewer");

    // The long rationale line must be present but clipped/scroll-contained
    // within the centre viewer rather than painting outside its pane/window.
    let long_lines: Vec<&TreeElement> = snap
        .elements
        .iter()
        .filter(|element| {
            element
                .text
                .as_deref()
                .is_some_and(|text| text.contains("LONG_LINE_START"))
        })
        .collect();
    assert!(
        !long_lines.is_empty(),
        "the long rationale line must be rendered in the text viewer"
    );
    for line in long_lines {
        assert_clipped_or_inside(&snap, line, pane.rect, "900x600 long-line text diff");
    }
    assert!(
        joined_texts(&snap).contains("LONG_LINE_START"),
        "the long-line text must be visible in the tree"
    );
}

// ---------------------------------------------------------------------------
// Judge additions: missing Stage 5 edge cases
// ---------------------------------------------------------------------------

fn typical_claim_repo(label: &str) -> (TempDir, PathBuf) {
    let temp = TempDir::new(label);
    let root = temp.path().to_path_buf();
    let claim_path = format!("artifacts/claims/{NODE_ID}.md");
    let spec = |content: &str| DecisionSpec {
        id: NODE_ID.to_string(),
        kind_type: "text".to_string(),
        title: "typical claim decision".to_string(),
        rationale: "// rationale\n".to_string(),
        claim_path: claim_path.clone(),
        claim_content: content.to_string(),
    };
    write_deccy_store(&root, &[spec("base claim\n")], &[]);
    git_init_store(&root);
    git_in(&root, &["add", "-A"]);
    git_in(&root, &["commit", "-qm", "base"]);

    write_deccy_store(&root, &[spec("changed claim content\n")], &[]);
    git_in(&root, &["add", "-A"]);
    git_in(&root, &["commit", "-qm", "change claim"]);
    (temp, root)
}

fn linear_history_repo(label: &str, commits: usize) -> (TempDir, PathBuf, Vec<String>) {
    let temp = TempDir::new(label);
    let root = temp.path().to_path_buf();
    base_store(&root, "// rev 0\n");
    git_init_store(&root);
    git_in(&root, &["add", "-A"]);
    git_in(&root, &["commit", "-qm", "rev 0"]);
    for index in 1..=commits {
        fs::write(
            root.join(format!(".deccy/rationale/{NODE_ID}.md")),
            format!("// rev {index}\n"),
        )
        .expect("write linear history rationale");
        git_in(&root, &["add", "-A"]);
        git_in(&root, &["commit", "-qm", &format!("rev {index}")]);
    }
    let revisions: Vec<String> = git_in(&root, &["log", "--format=%H"])
        .lines()
        .map(|line| short(line))
        .collect();
    (temp, root, revisions)
}

#[test]
fn compare_text_viewer_header_controls_stay_inside_pane_for_typical_claim_path() {
    let (_temp, root) = typical_claim_repo("stage5-judge-claim-viewer");
    let scratch = TempDir::new("stage5-judge-claim-viewer-scratch");
    let events = vec![
        json!({"t": 0.1, "type": "move", "key": "diff-mode", "wait_s": WAIT_S}),
        json!({"t": 0.2, "type": "tap", "key": format!("diff-mark-changed-{NODE_ID}"), "wait_s": WAIT_S}),
        json!({"t": 0.3, "type": "tap", "key": format!("diff-fact-claim-{NODE_ID}-0"), "wait_s": WAIT_S}),
        json!({"t": 0.4, "type": "move", "key": "diff-text-pane", "wait_s": 1.0}),
    ];
    let tree = scene_script_tree(
        &scratch,
        &root,
        "claim-viewer",
        "compare",
        events,
        SIZE_SMALL,
    );
    let snap = snapshot(&tree);

    let pane = assert_key(&snap, "diff-text-pane");
    for key in ["diff-text-wrap", "diff-text-close"] {
        let action = assert_key(&snap, key);
        assert!(
            action.rect.w >= 8.0 && action.rect.h >= 8.0,
            "{key:?} must remain visible/clickable at 900x600 with a realistic \
             50-char claim path, got {:?}",
            action.rect
        );
        assert!(
            pane.rect.contains(&action.rect, 1.0),
            "{key:?} {:?} must stay inside diff-text-pane {:?} at 900x600 even with a \
             realistic 50-char claim path",
            action.rect,
            pane.rect
        );
        snap.assert_key_in_window(key, 0.5);
    }
    assert_region_contained(&snap, "diff-text-pane", "900x600 claim text viewer");
}

#[test]
fn compare_long_history_virtualizes_rows_and_scroll_keeps_keys_and_selection() {
    let (_temp, root, revisions) = linear_history_repo("stage5-judge-long-history", 20);
    let scratch = TempDir::new("stage5-judge-long-history-scratch");

    let scrolled = snapshot(&script_tree(
        &scratch,
        &root,
        "long-scrolled",
        vec![
            json!({"t": 0.1, "type": "key", "name": "d"}),
            json!({"t": 0.2, "type": "move", "key": "diff-mode", "wait_s": WAIT_S}),
            json!({"t": 0.3, "type": "wheel", "key": "vcs-scroll", "dy": -300, "wait_s": 1.0}),
            json!({"t": 0.4, "type": "move", "key": "vcs-scroll", "wait_s": 0.5}),
        ],
        SIZE_LARGE,
    ));

    let overlay = assert_key(&scrolled, "diff-mode").rect;
    let graph = assert_key(&scrolled, "vcs-graph").rect;
    let worktree = assert_key(&scrolled, "vcs-worktree-row").rect;
    let scroll = assert_key(&scrolled, "vcs-scroll").rect;
    assert!(overlay.contains(&graph, 2.0));
    assert!(worktree.h > 0.0 && worktree.bottom() <= scroll.y + 1.0);
    assert_no_replay_controls(&scrolled);

    let rendered: Vec<String> = keys_with_prefix(&scrolled, "vcs-row-")
        .into_iter()
        .filter_map(|key| key.strip_prefix("vcs-row-").map(str::to_string))
        .collect();
    assert!(
        !rendered.is_empty() && rendered.len() < revisions.len(),
        "20-commit Compare history must virtualize rows: rendered {} of {}",
        rendered.len(),
        revisions.len()
    );
    let mut visible_target: Option<(String, Rect)> = None;
    for short_id in &rendered {
        let row_key = format!("vcs-row-{short_id}");
        let gutter_key = format!("vcs-gutter-{short_id}");
        let legacy_key = format!("diff-history-row-{short_id}");
        let row = assert_key(&scrolled, &row_key);
        assert_key(&scrolled, &gutter_key);
        assert_key(&scrolled, &legacy_key);
        assert!(row.rect.h > 0.0 && row.rect.w > 0.0);
        assert!(overlay.contains(&row.rect, 2.0));
        if row.rect.y >= scroll.y - 0.5 && row.rect.bottom() <= scroll.bottom() + 0.5 {
            visible_target = Some((short_id.clone(), row.rect));
        }
    }
    let (target_short, _target_rect) =
        visible_target.expect("a fully visible virtualized row must exist after scrolling");

    // Selecting the scrolled shared row through its key must update the side
    // marker even though the row was virtualized in after the scroll.
    let tapped = snapshot(&script_tree(
        &scratch,
        &root,
        "long-scrolled-tap",
        vec![
            json!({"t": 0.1, "type": "key", "name": "d"}),
            json!({"t": 0.2, "type": "move", "key": "diff-mode", "wait_s": WAIT_S}),
            json!({"t": 0.3, "type": "wheel", "key": "vcs-scroll", "dy": -300, "wait_s": 1.0}),
            json!({"t": 0.4, "type": "tap", "key": "diff-side-from", "wait_s": 0.3}),
            json!({"t": 0.5, "type": "tap", "key": format!("vcs-row-{target_short}"), "wait_s": WAIT_S}),
            json!({"t": 0.6, "type": "move", "key": "diff-side-from", "wait_s": 0.5}),
        ],
        SIZE_LARGE,
    ));
    let from_text = texts_under_key(&tapped, "diff-side-from").join(" ");
    assert!(
        from_text.contains(&target_short),
        "scrolled row {target_short:?} must become the From side, got {from_text:?}"
    );
    assert_no_replay_controls(&tapped);
}

#[test]
fn compare_repeated_side_swaps_refresh_and_toggles_do_not_panic() {
    let fixture = GitFixture::new();
    let scratch = TempDir::new("stage5-judge-stress");
    let base = short(&fixture.base_commit);
    let feature = short(&fixture.feature_commit);
    let other = short(&fixture.other_commit);

    let snap = snapshot(&script_tree(
        &scratch,
        fixture.root(),
        "stress",
        vec![
            json!({"t": 0.05, "type": "key", "name": "d"}),
            json!({"t": 0.1, "type": "move", "key": "diff-mode", "wait_s": 2.0}),
            json!({"t": 0.15, "type": "tap", "key": "diff-side-from", "wait_s": 0.2}),
            json!({"t": 0.2, "type": "tap", "key": format!("diff-history-row-{base}"), "wait_s": 0.4}),
            json!({"t": 0.25, "type": "tap", "key": "diff-side-to", "wait_s": 0.2}),
            json!({"t": 0.3, "type": "tap", "key": format!("diff-history-row-{feature}"), "wait_s": 0.4}),
            json!({"t": 0.35, "type": "tap", "key": "diff-swap", "wait_s": 0.2}),
            json!({"t": 0.4, "type": "tap", "key": "diff-swap", "wait_s": 0.2}),
            json!({"t": 0.45, "type": "tap", "key": "diff-swap", "wait_s": 0.2}),
            json!({"t": 0.5, "type": "tap", "key": "diff-side-from", "wait_s": 0.1}),
            json!({"t": 0.55, "type": "tap", "key": "diff-side-from", "wait_s": 0.1}),
            json!({"t": 0.6, "type": "tap", "key": format!("diff-history-row-{other}"), "wait_s": 0.4}),
            json!({"t": 0.65, "type": "tap", "key": "diff-history-working-tree", "wait_s": 0.4}),
            json!({"t": 0.7, "type": "tap", "key": "diff-refresh", "wait_s": 0.8}),
            json!({"t": 0.75, "type": "tap", "key": "vcs-worktree-row", "wait_s": 0.4}),
            json!({"t": 0.8, "type": "tap", "key": "diff-side-from", "wait_s": 0.1}),
            json!({"t": 0.85, "type": "tap", "key": format!("diff-history-row-{feature}"), "wait_s": 0.4}),
            json!({"t": 0.9, "type": "tap", "key": "diff-swap", "wait_s": 0.4}),
            json!({"t": 1.0, "type": "move", "key": "diff-counts", "wait_s": 1.0}),
        ],
        SIZE_LARGE,
    ));
    assert_key(&snap, "diff-mode");
    assert_key(&snap, "vcs-graph");
    assert_key(&snap, "diff-counts");
    assert_no_replay_controls(&snap);
    let from_text = texts_under_key(&snap, "diff-side-from").join(" ");
    let to_text = texts_under_key(&snap, "diff-side-to").join(" ");
    assert!(
        from_text.contains("working tree"),
        "after the final swap From must be the working tree, got {from_text:?}"
    );
    assert!(
        to_text.contains(&feature),
        "after the final swap To must be {feature:?}, got {to_text:?}"
    );
}

#[test]
fn conflict_workspace_side_and_region_actions_stay_inside_the_workspace_width() {
    let (temp, root) = conflict_repo("stage5-judge-conflict-actions");
    let scratch = TempDir::new("stage5-judge-conflict-actions-scratch");
    for size in ["1440x900", "1100x720", SIZE_SMALL] {
        let tree = script_tree(
            &scratch,
            &root,
            &format!("conflict-actions-{size}"),
            conflict_workspace_events(),
            size,
        );
        let snap = snapshot(&tree);
        let workspace = assert_key(&snap, "conflict-document").rect;
        assert_key(&snap, "conflict-workspace-body");

        for key in [
            "conflict-open-editor",
            "conflict-mark-resolved",
            "conflict-workspace-close",
        ] {
            let action = assert_key(&snap, key);
            assert!(
                workspace.contains(&action.rect, 1.0),
                "{size}: header action {key:?} {:?} must stay inside workspace {:?}",
                action.rect,
                workspace
            );
        }

        // These controls sit in the vertically-scrolling body; horizontal
        // overflow is clipped and unreachable, so every action must fit the
        // workspace width even at 900x600.
        for key in [
            "conflict-take-side-0",
            "conflict-take-side-1",
            "conflict-region-0-side-0",
            "conflict-region-0-side-1",
            "conflict-region-0-both",
            "conflict-apply-regions",
        ] {
            let Some(action) = snap.element_by_key(key) else {
                continue;
            };
            assert!(
                action.rect.w >= 12.0 && action.rect.h >= 14.0,
                "{size}: {key:?} must stay readable/clickable, got {:?}",
                action.rect
            );
            assert!(
                action.rect.x >= workspace.x - 1.0
                    && action.rect.right() <= workspace.right() + 1.0,
                "{size}: {key:?} {:?} is clipped horizontally outside workspace {:?} \
                 (scroll body is vertical-only, so it cannot be reached)",
                action.rect,
                workspace
            );
        }
    }
    drop(temp);
}

#[test]
fn conflict_workspace_header_actions_stay_inside_after_right_rail_widened() {
    let (temp, root) = conflict_repo("stage5-judge-conflict-rail");
    let scratch = TempDir::new("stage5-judge-conflict-rail-scratch");
    let events = vec![
        json!({"t": 0.05, "type": "drag", "key": "right-grip", "dx": -60.0, "dy": 0.0, "dur": 0.1}),
        json!({"t": 0.15, "type": "key", "name": "c"}),
        json!({"t": 0.25, "type": "move", "key": "conflict-mode", "wait_s": WAIT_S}),
        json!({"t": 0.35, "type": "tap", "key": "conflict-row-f.txt", "wait_s": WAIT_S}),
        json!({"t": 2.0, "type": "mark", "name": "end"}),
    ];
    let tree = script_tree(&scratch, &root, "conflict-rail-wider", events, SIZE_SMALL);
    let snap = snapshot(&tree);
    let workspace = assert_key(&snap, "conflict-document").rect;
    assert!(
        workspace.w > 0.0 && workspace.h > 0.0,
        "conflict workspace must remain usable after rail resize: {workspace:?}"
    );
    for key in [
        "conflict-open-editor",
        "conflict-mark-resolved",
        "conflict-workspace-close",
    ] {
        let action = assert_key(&snap, key);
        assert!(
            action.rect.w >= 12.0 && action.rect.h >= 14.0,
            "900x600 with right rail widened 60px: {key:?} must stay readable/clickable, \
             got {:?}",
            action.rect
        );
        assert!(
            workspace.contains(&action.rect, 1.0),
            "900x600 with right rail widened 60px: {key:?} {:?} must stay inside \
             conflict-document {:?}",
            action.rect,
            workspace
        );
        snap.assert_key_in_window(key, 0.5);
    }
    snap.assert_keys_no_overlap(
        &[
            "conflict-open-editor",
            "conflict-mark-resolved",
            "conflict-workspace-close",
        ],
        0.5,
    );
    drop(temp);
}

#[test]
fn conflict_workspace_side_and_region_actions_stay_clickable_after_right_rail_widened() {
    let (temp, root) = conflict_repo("stage5-judge-conflict-rail-actions");
    let scratch = TempDir::new("stage5-judge-conflict-rail-actions-scratch");
    let events = vec![
        json!({"t": 0.05, "type": "drag", "key": "right-grip", "dx": -60.0, "dy": 0.0, "dur": 0.1}),
        json!({"t": 0.15, "type": "key", "name": "c"}),
        json!({"t": 0.25, "type": "move", "key": "conflict-mode", "wait_s": WAIT_S}),
        json!({"t": 0.35, "type": "tap", "key": "conflict-row-f.txt", "wait_s": WAIT_S}),
        // Give the background load simulated frames to land, then scroll the
        // vertically-scrollable body down to the region controls and tap side 0
        // at the narrowed ~155px workspace width.
        json!({"t": 2.5, "type": "wheel", "key": "conflict-workspace-body", "dy": -300, "wait_s": WAIT_S}),
        json!({"t": 3.0, "type": "tap", "key": "conflict-region-0-side-0", "wait_s": WAIT_S}),
        json!({"t": 3.5, "type": "mark", "name": "end"}),
    ];
    let tree = script_tree(&scratch, &root, "conflict-rail-actions", events, SIZE_SMALL);
    let snap = snapshot(&tree);
    let workspace = assert_key(&snap, "conflict-document").rect;
    assert!(
        workspace.w > 100.0 && workspace.w < 190.0,
        "widening the right rail by 60px should leave a narrow but usable workspace, got {:?}",
        workspace
    );
    assert_key(&snap, "conflict-workspace-header");
    assert_key(&snap, "conflict-workspace-body");

    for key in [
        "conflict-open-editor",
        "conflict-mark-resolved",
        "conflict-workspace-close",
        "conflict-take-side-0",
        "conflict-take-side-1",
        "conflict-region-0-side-0",
        "conflict-region-0-side-1",
        "conflict-region-0-both",
        "conflict-apply-regions",
    ] {
        let action = assert_key(&snap, key);
        assert!(
            action.rect.w >= 12.0 && action.rect.h >= 14.0,
            "narrow conflict workspace: {key:?} must stay visible/clickable, got {:?}",
            action.rect
        );
        assert!(
            action.rect.x >= workspace.x - 1.0
                && action.rect.right() <= workspace.right() + 1.0,
            "narrow conflict workspace: {key:?} {:?} must not overflow horizontally past \
             workspace {:?}",
            action.rect,
            workspace
        );
    }
    for key in [
        "conflict-open-editor",
        "conflict-mark-resolved",
        "conflict-workspace-close",
    ] {
        assert!(
            workspace.contains(&assert_key(&snap, key).rect, 1.0),
            "narrow conflict workspace: {key:?} must stay inside conflict-document {:?}",
            workspace
        );
        snap.assert_key_in_window(key, 0.5);
    }

    // Tapping the region side button at this width must actually select it:
    // with the single fixture region chosen, the merged preview appears.
    let preview = assert_key(&snap, "conflict-merged-preview");
    let preview_text = texts_under_key(&snap, "conflict-merged-preview").join(" ");
    assert!(
        preview_text.to_lowercase().contains("ours"),
        "tapping side 0 at the narrowed workspace must select it and show the merged \
         preview, got {preview_text:?}"
    );
    assert!(
        preview.rect.w > 0.0 && preview.rect.h > 0.0,
        "merged preview must render: {:?}",
        preview.rect
    );
    drop(temp);
}

