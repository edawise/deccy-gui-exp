//! Stage 4B red contract: VCS graph overlay, branch heads, replay sliders and
//! the accumulated normal view.
//!
//! These tests drive the real binary headlessly against the Stage 0 git
//! fixture (`common::GitFixture`) and inspect the emitted element tree. They
//! encode the user-visible Stage 4B contract only; no production code is
//! assumed beyond the documented keys.

mod common;
mod stage1b_support;

use std::path::Path;
use std::process::Command;
use std::time::Duration;

use common::{
    write_deccy_store, write_script, DecisionSpec, GitFixture, Rect, TempDir, TreeSnapshot,
};
use serde_json::{json, Value};

const SIZE_LARGE: &str = "1440x900";
const SIZE_SMALL: &str = "900x600";
const WAIT_S: f64 = 4.0;
const TIMEOUT: Duration = Duration::from_secs(60);

// ---------------------------------------------------------------------------
// Headless driver helpers
// ---------------------------------------------------------------------------

fn short(id: &str) -> String {
    id.chars().take(8).collect()
}

fn script_tree(
    scratch: &TempDir,
    store: &Path,
    name: &str,
    events: Vec<Value>,
    size: &str,
    realtime: bool,
) -> String {
    let script = Value::Array(events).to_string();
    let script_path = write_script(scratch, &format!("{name}.script.json"), &script);
    let tree_path = scratch.file(&format!("{name}.tree.json"));
    let script_arg = script_path
        .to_str()
        .expect("utf-8 script path")
        .to_string();
    let mut extra = vec!["--script", script_arg.as_str()];
    if realtime {
        extra.push("--realtime");
    }
    stage1b_support::gui_tree_bounded(&tree_path, store, size, &extra, TIMEOUT)
}

/// Initial waits: the listing has produced the VCS graph rows, the
/// accumulated diff has mounted the removed `B` card, and the pointer leaves
/// any card hover state clean before the next gesture.
fn baseline_events(fixture: &GitFixture) -> Vec<Value> {
    vec![
        json!({
            "t": 0.1,
            "type": "move",
            "key": format!("vcs-row-{}", short(&fixture.base_commit)),
            "wait_s": WAIT_S
        }),
        json!({
            "t": 0.2,
            "type": "move",
            "key": format!("card-{}", fixture.id("B")),
            "wait_s": WAIT_S
        }),
        json!({"t": 0.3, "type": "move", "key": "history-overlay"}),
    ]
}

fn snapshot(tree: &str) -> TreeSnapshot {
    TreeSnapshot::parse(tree)
}

fn texts(s: &TreeSnapshot) -> Vec<String> {
    s.elements
        .iter()
        .filter_map(|element| element.text.clone())
        .collect()
}

fn joined_texts(s: &TreeSnapshot) -> String {
    texts(s).join("\n")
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

fn element<'a>(s: &'a TreeSnapshot, key: &str) -> &'a common::TreeElement {
    s.element_by_key(key)
        .unwrap_or_else(|| panic!("expected keyed element {key:?}\ntree keys: {:?}", keys(s)))
}

fn assert_key(s: &TreeSnapshot, key: &str) -> common::TreeElement {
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

fn assert_card_visible(s: &TreeSnapshot, fixture: &GitFixture, name: &str) {
    let key = format!("card-{}", fixture.id(name));
    let card = assert_key(s, &key);
    assert!(
        card.rect.w > 2.0 && card.rect.h > 2.0,
        "expected visible {key:?} card {name} with a nonzero rect, got {:?}",
        card.rect
    );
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

fn assert_inside_overlay(s: &TreeSnapshot, key: &str, overlay: &Rect) {
    let rect = element(s, key).rect;
    assert!(
        overlay.contains(&rect, 2.0),
        "{key:?} rect {:?} must stay inside history-overlay {:?}",
        rect,
        overlay
    );
}

fn assert_read_only(s: &TreeSnapshot) {
    assert_no_key(s, "history-readonly");
    let joined = joined_texts(s).to_lowercase();
    assert!(
        !joined.contains("read-only") && !joined.contains("read only"),
        "the revision read-only indicator must stay removed\ntexts:\n{}",
        joined_texts(s)
    );
}

fn assert_not_read_only(s: &TreeSnapshot) {
    let joined = joined_texts(s).to_lowercase();
    assert!(
        !joined.contains("read-only") && !joined.contains("read only"),
        "no revision read-only text may appear\ntexts:\n{}",
        joined_texts(s)
    );
}

fn assert_no_legacy_history_keys(s: &TreeSnapshot) {
    for key in [
        "history-scope",
        "history-breadcrumb",
        "history-range-status",
        "history-follow",
        "history-layers",
        "history-origins",
        "history-working-tree",
        "history-previous",
        "history-next",
        "history-anchor",
        "history-branch-filter",
        "history-paths-title",
        "history-strip",
    ] {
        assert_no_key(s, key);
    }
    assert_no_keys_with_prefix(s, "history-row:");
    assert_no_keys_with_prefix(s, "history-version:");
}

fn assert_no_overlay_filler(s: &TreeSnapshot) {
    let overlay_text = texts_under_key(s, "history-overlay")
        .join("\n")
        .to_lowercase();
    for filler in [
        "scope:",
        "range: final",
        "range: provisional",
        "follow: on",
        "follow: off",
        "layers: on",
        "layers: off",
        "origins: on",
        "origins: off",
        "changed paths",
        "filter branches",
    ] {
        assert!(
            !overlay_text.contains(filler),
            "Stage 2 overlay filler {filler:?} must not return\ntext:\n{overlay_text}"
        );
    }
    for text in texts_under_key(s, "history-overlay") {
        assert!(
            !text.starts_with("branch "),
            "the old branch button wall must not return, found text {text:?}"
        );
    }
}

fn assert_mark_text(s: &TreeSnapshot, expected: &str) {
    let parts = texts_under_key(s, "inspector-status");
    assert!(
        parts.iter().any(|text| text.contains(expected)),
        "inspector status must include {expected:?}, got {parts:?}\ntexts:\n{}",
        joined_texts(s)
    );
}

fn assert_no_mark_text(s: &TreeSnapshot) {
    let parts = texts_under_key(s, "inspector-status");
    for label in ["+ added", "~ changed", "− removed"] {
        assert!(
            !parts.iter().any(|text| text.contains(label)),
            "expected no accumulated mark {label:?} in inspector status, got {parts:?}"
        );
    }
}

fn title_text(s: &TreeSnapshot, fixture: &GitFixture, name: &str) -> Vec<String> {
    texts_under_key(s, &format!("card-{}", fixture.id(name)))
}

fn assert_card_title(s: &TreeSnapshot, fixture: &GitFixture, name: &str, title: &str) {
    let texts = title_text(s, fixture, name);
    assert!(
        texts.iter().any(|text| text == title),
        "card {name} must show title {title:?}, got {texts:?}"
    );
}

fn assert_card_has_no_title(s: &TreeSnapshot, fixture: &GitFixture, name: &str, title: &str) {
    let texts = title_text(s, fixture, name);
    assert!(
        !texts.iter().any(|text| text == title),
        "card {name} must not show committed title {title:?}, got {texts:?}"
    );
}

fn search_select_events(start: f64, query: &str) -> Vec<Value> {
    vec![
        json!({"t": start, "type": "key", "name": "/"}),
        json!({
            "t": start + 0.1,
            "type": "type",
            "text": query,
            "every": 0.005
        }),
        json!({"t": start + 0.5, "type": "key", "name": "Enter"}),
    ]
}

fn assert_actions_withheld(s: &TreeSnapshot) {
    assert_key(s, "actions-menu");
    assert_no_key(s, "actions-revision-note");
    for prefix in [
        "action-validate",
        "action-repin",
        "action-refresh",
        "action-link",
    ] {
        assert_no_keys_with_prefix(s, prefix);
    }
}

fn assert_actions_available(s: &TreeSnapshot) {
    assert_key(s, "actions-menu");
    assert_key(s, "action-validate");
    assert_no_key(s, "actions-revision-note");
}

// ---------------------------------------------------------------------------
// A tiny single-branch repository used to compare one-lane gutter width.
// ---------------------------------------------------------------------------

fn git_in(root: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(root)
        .args(args)
        .output()
        .expect("run git");
    assert!(
        out.status.success(),
        "git {args:?} failed in {}:\nstdout: {}\nstderr: {}",
        root.display(),
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

/// Build and return `(temp_dir, root, short_commit)` for a one-commit repo.
fn single_lane_repo() -> (TempDir, std::path::PathBuf, String) {
    let temp = TempDir::new("stage4b-single-lane");
    let root = temp.path().to_path_buf();
    let id = "zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz";
    write_deccy_store(
        &root,
        &[DecisionSpec {
            id: id.to_string(),
            kind_type: "text".to_string(),
            title: "single lane decision".to_string(),
            rationale: "// single lane\n".to_string(),
            claim_path: "artifacts/claims/single.md".to_string(),
            claim_content: "// single lane\n".to_string(),
        }],
        &[],
    );
    git_in(&root, &["init", "-q", "-b", "main"]);
    git_in(&root, &["config", "user.name", "stage4b fixture"]);
    git_in(&root, &["config", "user.email", "fixture@example.com"]);
    git_in(&root, &["config", "commit.gpgsign", "false"]);
    git_in(&root, &["add", "-A"]);
    git_in(&root, &["commit", "-q", "-m", "single lane commit"]);
    let commit = git_in(&root, &["rev-parse", "HEAD"]);
    let commit_short = short(&commit);
    (temp, root, commit_short)
}

// ---------------------------------------------------------------------------
// 1. VCS graph overlay content
// ---------------------------------------------------------------------------

#[test]
fn history_overlay_renders_vcs_graph_rows_gutters_branch_heads_and_worktree_row() {
    let fixture = GitFixture::new();
    let scratch = TempDir::new("stage4b-overlay-content");
    let tree = script_tree(
        &scratch,
        fixture.root(),
        "overlay",
        baseline_events(&fixture),
        SIZE_LARGE,
        false,
    );
    let snap = snapshot(&tree);

    assert_key(&snap, "history-overlay");
    assert_key(&snap, "vcs-graph");
    assert_no_legacy_history_keys(&snap);
    assert_no_overlay_filler(&snap);
    assert_not_read_only(&snap);
    assert_no_key(&snap, "history-readonly");
    assert_no_key(&snap, "history-return-working-tree");

    let overlay = assert_key(&snap, "history-overlay").rect;
    let worktree_row = assert_key(&snap, "vcs-worktree-row");
    assert!(
        worktree_row.rect.w > 0.0 && worktree_row.rect.h > 0.0,
        "working-tree row must render: {:?}",
        worktree_row.rect
    );
    let worktree_text = texts_under_key(&snap, "vcs-worktree-row")
        .join(" ")
        .to_lowercase();
    assert!(
        worktree_text.contains("working"),
        "vcs-worktree-row must name the working tree, got {worktree_text:?}"
    );
    assert_key(&snap, "vcs-gutter-worktree");
    assert!(element(&snap, "vcs-gutter-worktree").rect.w > 0.0);

    let commits: Vec<(String, String)> = fixture
        .git(&["log", "--all", "--format=%H%x09%s"])
        .lines()
        .filter_map(|line| line.split_once('\t'))
        .map(|(commit, subject)| (commit.to_string(), subject.to_string()))
        .collect();
    assert_eq!(commits.len(), 6, "fixture has six commits");

    let mut gutter_widths = Vec::new();
    for (commit, subject) in &commits {
        let commit_short = short(commit);
        let row_key = format!("vcs-row-{commit_short}");
        let gutter_key = format!("vcs-gutter-{commit_short}");
        let row = assert_key(&snap, &row_key);
        assert!(
            row.rect.w > 0.0 && row.rect.h > 0.0,
            "{row_key:?} must have a visible row rect, got {:?}",
            row.rect
        );
        assert!(
            center_y(&row.rect) > center_y(&worktree_row.rect),
            "working-tree row must be pinned above every revision row; \
             worktree {:?}, {row_key} {:?}",
            worktree_row.rect,
            row.rect
        );
        let row_text = texts_under_key(&snap, &row_key).join(" ");
        assert!(
            row_text.to_lowercase().contains(&commit_short.to_lowercase()),
            "{row_key:?} must show the short commit id {commit_short:?}, got {row_text:?}"
        );
        assert!(
            row_text.contains(subject),
            "{row_key:?} must show the commit subject {subject:?}, got {row_text:?}"
        );
        let gutter = assert_key(&snap, &gutter_key);
        assert!(
            gutter.rect.w > 0.0 && gutter.rect.h > 0.0,
            "{gutter_key:?} must render a lane gutter, got {:?}",
            gutter.rect
        );
        assert!(
            overlay.contains(&gutter.rect, 2.0),
            "{gutter_key:?} must stay inside the overlay: {:?} vs {:?}",
            gutter.rect,
            overlay
        );
        gutter_widths.push(gutter.rect.w);
    }

    // Branch heads live on their head commit rows.
    for (branch, head) in [
        ("main", &fixture.main_commit),
        ("feature", &fixture.feature_commit),
        ("other", &fixture.other_commit),
    ] {
        let branch_key = format!("vcs-branch-{branch}");
        let branch_el = assert_key(&snap, &branch_key);
        assert!(
            overlay.contains(&branch_el.rect, 2.0),
            "{branch_key:?} must stay inside the overlay: {:?} vs {:?}",
            branch_el.rect,
            overlay
        );
        assert_aligned_with_row(
            &snap,
            &branch_key,
            &format!("vcs-row-{}", short(head)),
        );
    }

    // Replay controls for the default selected current branch (main).
    assert_key(&snap, "replay-handle-main");
    assert_key(&snap, "replay-base-main");
    assert_no_key(&snap, "replay-handle-feature");
    assert_no_key(&snap, "replay-base-feature");
    assert_aligned_with_row(&snap, "replay-handle-main", "vcs-worktree-row");
    assert_aligned_with_row(
        &snap,
        "replay-base-main",
        &format!("vcs-row-{}", short(&fixture.base_commit)),
    );

    // Three branches must make the revision gutter wider than a single-lane
    // gutter from the same component on a one-commit repo.
    let (single_temp, single_root, single_short) = single_lane_repo();
    let single_tree = script_tree(
        &scratch,
        &single_root,
        "single-lane",
        vec![
            json!({
                "t": 0.1,
                "type": "move",
                "key": format!("vcs-row-{single_short}"),
                "wait_s": WAIT_S
            }),
            json!({"t": 0.2, "type": "move", "key": "history-overlay"}),
        ],
        SIZE_LARGE,
        false,
    );
    let single_snap = snapshot(&single_tree);
    let single_gutter = assert_key(&single_snap, &format!("vcs-gutter-{single_short}"));
    assert!(
        single_gutter.rect.w > 0.0,
        "single-lane gutter must render: {:?}",
        single_gutter.rect
    );
    let multi_gutter = gutter_widths
        .iter()
        .copied()
        .fold(0.0_f32, f32::max);
    assert!(
        multi_gutter > single_gutter.rect.w * 1.2
            && multi_gutter >= single_gutter.rect.w + 4.0,
        "three-branch fixture gutter width {multi_gutter} must reflect multiple lanes \
         and be wider than the single-lane gutter width {} (single repo at {})",
        single_gutter.rect.w,
        single_temp.path().display()
    );
}

// ---------------------------------------------------------------------------
// 2. Branch head selection / primary ordering / replay handles
// ---------------------------------------------------------------------------

#[test]
fn branch_heads_toggle_primary_and_keep_per_branch_replay_handles() {
    let fixture = GitFixture::new();
    let scratch = TempDir::new("stage4b-branches");

    // Selecting feature makes it primary: its head snapshot is displayed,
    // feature replay controls appear and main's controls stay.
    let mut events = baseline_events(&fixture);
    events.push(json!({"t": 0.4, "type": "tap", "key": "vcs-branch-feature"}));
    events.push(json!({
        "t": 0.5,
        "type": "move",
        "key": format!("card-{}", fixture.id("H")),
        "wait_s": WAIT_S
    }));
    events.push(json!({"t": 0.6, "type": "move", "key": "history-overlay"}));
    let feature_tree = script_tree(
        &scratch,
        fixture.root(),
        "feature-primary",
        events,
        SIZE_LARGE,
        false,
    );
    let feature = snapshot(&feature_tree);

    assert_key(&feature, "vcs-branch-main");
    assert_key(&feature, "vcs-branch-feature");
    assert_key(&feature, "vcs-branch-other");
    for name in ["H", "I", "E4", "E5"] {
        assert_card_visible(&feature, &fixture, name);
    }
    assert_no_key(&feature, &format!("card-{}", fixture.id("K")));
    assert_no_key(&feature, &format!("card-{}", fixture.id("E7")));

    assert_key(&feature, "replay-handle-main");
    assert_key(&feature, "replay-base-main");
    assert_key(&feature, "replay-handle-feature");
    assert_key(&feature, "replay-base-feature");
    assert_aligned_with_row(&feature, "replay-handle-main", "vcs-worktree-row");
    assert_aligned_with_row(
        &feature,
        "replay-handle-feature",
        &format!("vcs-row-{}", short(&fixture.feature_commit)),
    );
    assert_aligned_with_row(
        &feature,
        "replay-base-feature",
        &format!("vcs-row-{}", short(&fixture.base_commit)),
    );

    // A non-current primary branch is historical and read-only.
    assert_no_key(&feature, "history-readonly");
    assert_key(&feature, "history-return-working-tree");
    assert_read_only(&feature);

    // Pressing selected non-primary main makes it primary again without
    // deselecting feature: working snapshot and both handles remain.
    let mut events = baseline_events(&fixture);
    events.push(json!({"t": 0.4, "type": "tap", "key": "vcs-branch-feature"}));
    events.push(json!({
        "t": 0.5,
        "type": "move",
        "key": format!("card-{}", fixture.id("H")),
        "wait_s": WAIT_S
    }));
    events.push(json!({"t": 0.6, "type": "tap", "key": "vcs-branch-main"}));
    events.push(json!({
        "t": 0.7,
        "type": "move",
        "key": format!("card-{}", fixture.id("K")),
        "wait_s": WAIT_S
    }));
    events.push(json!({"t": 0.8, "type": "move", "key": "history-overlay"}));
    let main_tree = script_tree(
        &scratch,
        fixture.root(),
        "main-primary-feature-selected",
        events,
        SIZE_LARGE,
        false,
    );
    let main_again = snapshot(&main_tree);

    assert_key(&main_again, "replay-handle-main");
    assert_key(&main_again, "replay-handle-feature");
    assert_aligned_with_row(&main_again, "replay-handle-main", "vcs-worktree-row");
    assert_aligned_with_row(
        &main_again,
        "replay-handle-feature",
        &format!("vcs-row-{}", short(&fixture.feature_commit)),
    );
    assert_card_visible(&main_again, &fixture, "K");
    assert_card_visible(&main_again, &fixture, "E7");
    assert_no_key(&main_again, &format!("card-{}", fixture.id("H")));
    assert_no_key(&main_again, &format!("card-{}", fixture.id("I")));
    assert_no_key(&main_again, "history-readonly");
    assert_not_read_only(&main_again);
}

// ---------------------------------------------------------------------------
// 3. Accumulated normal view: cards, titles and inspector marks
// ---------------------------------------------------------------------------

#[test]
fn normal_view_shows_accumulated_cards_title_and_inspector_marks() {
    let fixture = GitFixture::new();
    let scratch = TempDir::new("stage4b-accumulated");

    let tree = script_tree(
        &scratch,
        fixture.root(),
        "accumulated",
        baseline_events(&fixture),
        SIZE_LARGE,
        false,
    );
    let snap = snapshot(&tree);

    // Removed cards from the base snapshot and added cards from either end of
    // the range are visible even under default collapsed expansion.
    for name in ["B", "E1", "K", "E7", "F", "G", "E3"] {
        assert_card_visible(&snap, &fixture, name);
    }

    // A's displayed title is the working-tree snapshot title, not a commit's.
    assert_card_visible(&snap, &fixture, "A");
    assert_card_title(&snap, &fixture, "A", "storage: graph snapshots (working)");
    assert_card_has_no_title(&snap, &fixture, "A", "storage: graph snapshots v2");
    assert_card_has_no_title(&snap, &fixture, "A", "storage: graph snapshots");

    // Selecting cards shows the accumulated mark in the inspector status.
    let card_status = |name: &str, key: &str| -> TreeSnapshot {
        let mut events = baseline_events(&fixture);
        events.push(json!({"t": 0.4, "type": "key", "name": "h"}));
        events.push(json!({"t": 0.5, "type": "tap", "key": key}));
        events.push(json!({"t": 0.6, "type": "mark", "name": "selected"}));
        let tree = script_tree(
            &scratch,
            fixture.root(),
            &format!("select-{name}"),
            events,
            SIZE_LARGE,
            false,
        );
        snapshot(&tree)
    };

    let selected_k = card_status("K", &format!("card-{}", fixture.id("K")));
    assert_mark_text(&selected_k, "+ added");

    let selected_a = card_status("A", &format!("card-{}", fixture.id("A")));
    assert_mark_text(&selected_a, "~ changed");

    let selected_b = card_status("B", &format!("card-{}", fixture.id("B")));
    assert_mark_text(&selected_b, "− removed");

    // C is unchanged over main's range base -> working tree: no mark.
    let selected_c = card_status("C", &format!("card-{}", fixture.id("C")));
    let details_c = texts_under_key(&selected_c, "inspector-details").join(" ");
    assert!(
        details_c.contains(fixture.id("C"))
            || details_c.contains("schema: canonical json"),
        "tapping card-C must select it in the inspector, got {details_c:?}"
    );
    assert_no_mark_text(&selected_c);
}

// ---------------------------------------------------------------------------
// 4. Focus handle drag changes snapshot / range; read-only guards
// ---------------------------------------------------------------------------

#[test]
fn focus_handle_drag_moves_snapshot_range_and_readonly_guards() {
    let fixture = GitFixture::new();
    let scratch = TempDir::new("stage4b-drag");

    let base_tree = script_tree(
        &scratch,
        fixture.root(),
        "drag-baseline",
        baseline_events(&fixture),
        SIZE_LARGE,
        false,
    );
    let base_snap = snapshot(&base_tree);
    let handle = assert_key(&base_snap, "replay-handle-main").rect;
    let main_row_key = format!("vcs-row-{}", short(&fixture.main_commit));
    let base_row_key = format!("vcs-row-{}", short(&fixture.base_commit));
    let main_row = assert_key(&base_snap, &main_row_key).rect;
    let base_row = assert_key(&base_snap, &base_row_key).rect;
    let dy_to_main = center_y(&main_row) - center_y(&handle);

    // Drag to main_commit: display main_commit, main-added cards remain,
    // working-only cards disappear, removed B/E1 stay from base -> main_commit.
    let mut events = baseline_events(&fixture);
    events.push(json!({
        "t": 0.4,
        "type": "drag",
        "key": "replay-handle-main",
        "dx": 0.0,
        "dy": dy_to_main,
        "dur": 0.15
    }));
    events.push(json!({"t": 0.8, "type": "tap", "key": "actions-button"}));
    events.push(json!({"t": 2.5, "type": "mark", "name": "settled"}));
    let main_tree = script_tree(
        &scratch,
        fixture.root(),
        "drag-main",
        events,
        SIZE_LARGE,
        true,
    );
    let main_snap = snapshot(&main_tree);

    assert_aligned_with_row(&main_snap, "replay-handle-main", &main_row_key);
    assert_aligned_with_row(&main_snap, "replay-base-main", &base_row_key);
    assert_no_key(&main_snap, &format!("card-{}", fixture.id("K")));
    assert_no_key(&main_snap, &format!("card-{}", fixture.id("E7")));
    assert_card_visible(&main_snap, &fixture, "B");
    assert_card_visible(&main_snap, &fixture, "E1");
    assert_card_visible(&main_snap, &fixture, "A");
    assert_card_title(&main_snap, &fixture, "A", "storage: graph snapshots v2");
    assert_card_has_no_title(&main_snap, &fixture, "A", "storage: graph snapshots (working)");
    assert_no_key(&main_snap, "history-readonly");
    assert_key(&main_snap, "history-return-working-tree");
    assert_read_only(&main_snap);
    assert_actions_withheld(&main_snap);

    // Drag again from main_commit to base_commit: range empty, display base
    // snapshot, main-added cards disappear and B/E1 are normal present cards.
    let handle_after_main = assert_key(&main_snap, "replay-handle-main").rect;
    let dy_to_base = center_y(&base_row) - center_y(&handle_after_main);
    let mut events = baseline_events(&fixture);
    events.push(json!({
        "t": 0.4,
        "type": "drag",
        "key": "replay-handle-main",
        "dx": 0.0,
        "dy": dy_to_main,
        "dur": 0.15
    }));
    events.push(json!({
        "t": 0.9,
        "type": "drag",
        "key": "replay-handle-main",
        "dx": 0.0,
        "dy": dy_to_base,
        "dur": 0.15
    }));
    events.extend(search_select_events(1.4, fixture.id("B")));
    events.push(json!({"t": 2.8, "type": "mark", "name": "settled"}));
    let base_range_tree = script_tree(
        &scratch,
        fixture.root(),
        "drag-base",
        events,
        SIZE_LARGE,
        true,
    );
    let base_range = snapshot(&base_range_tree);

    assert_aligned_with_row(&base_range, "replay-handle-main", &base_row_key);
    assert_no_key(&base_range, &format!("card-{}", fixture.id("F")));
    assert_no_key(&base_range, &format!("card-{}", fixture.id("G")));
    assert_no_key(&base_range, &format!("card-{}", fixture.id("E3")));
    assert_card_visible(&base_range, &fixture, "B");
    assert_card_visible(&base_range, &fixture, "E1");
    assert_card_visible(&base_range, &fixture, "A");
    assert_card_title(&base_range, &fixture, "A", "storage: graph snapshots");
    assert_card_has_no_title(&base_range, &fixture, "A", "storage: graph snapshots v2");
    assert_card_has_no_title(
        &base_range,
        &fixture,
        "A",
        "storage: graph snapshots (working)",
    );
    let details_b = texts_under_key(&base_range, "inspector-details").join(" ");
    assert!(
        details_b.contains(fixture.id("B")) || details_b.contains("model: node snapshot"),
        "card-B must be selectable as a normal present card, got {details_b:?}"
    );
    assert_no_mark_text(&base_range);
    assert_no_key(&base_range, "history-readonly");
    assert_key(&base_range, "history-return-working-tree");

    // The read-only return action restores working-tree focus and actions.
    let mut events = baseline_events(&fixture);
    events.push(json!({
        "t": 0.4,
        "type": "drag",
        "key": "replay-handle-main",
        "dx": 0.0,
        "dy": dy_to_main,
        "dur": 0.15
    }));
    events.push(json!({
        "t": 0.6,
        "type": "tap",
        "key": "history-return-working-tree",
        "wait_s": WAIT_S
    }));
    events.push(json!({
        "t": 0.7,
        "type": "move",
        "key": format!("card-{}", fixture.id("K")),
        "wait_s": WAIT_S
    }));
    events.push(json!({"t": 0.8, "type": "tap", "key": "actions-button"}));
    events.push(json!({"t": 0.9, "type": "mark", "name": "returned"}));
    let returned_tree = script_tree(
        &scratch,
        fixture.root(),
        "return-working-tree",
        events,
        SIZE_LARGE,
        false,
    );
    let returned = snapshot(&returned_tree);
    assert_aligned_with_row(&returned, "replay-handle-main", "vcs-worktree-row");
    assert_no_key(&returned, "history-readonly");
    assert_no_key(&returned, "history-return-working-tree");
    assert_not_read_only(&returned);
    assert_actions_available(&returned);
    assert_card_visible(&returned, &fixture, "K");
    assert_card_visible(&returned, &fixture, "E7");
}

// ---------------------------------------------------------------------------
// 5. Base override via secondary-click and reset
// ---------------------------------------------------------------------------

#[test]
fn secondary_click_sets_primary_range_base_and_reset_restores_fork_base() {
    let fixture = GitFixture::new();
    let scratch = TempDir::new("stage4b-base-override");
    let main_row_key = format!("vcs-row-{}", short(&fixture.main_commit));
    let base_row_key = format!("vcs-row-{}", short(&fixture.base_commit));

    // Secondary-click main_commit row: main base becomes main_commit, so the
    // range is main_commit -> working tree and B/E1 are no longer removed.
    let mut events = baseline_events(&fixture);
    events.push(json!({
        "t": 0.4,
        "type": "secondary-click",
        "key": main_row_key
    }));
    events.push(json!({"t": 2.2, "type": "mark", "name": "settled"}));
    let override_tree = script_tree(
        &scratch,
        fixture.root(),
        "base-override",
        events,
        SIZE_LARGE,
        true,
    );
    let override_snap = snapshot(&override_tree);

    assert_key(&override_snap, "replay-base-main");
    assert_aligned_with_row(&override_snap, "replay-base-main", &main_row_key);
    assert_aligned_with_row(&override_snap, "replay-handle-main", "vcs-worktree-row");
    assert_key(&override_snap, "history-reset-base");
    assert_no_key(&override_snap, &format!("card-{}", fixture.id("B")));
    assert_no_key(&override_snap, &format!("card-{}", fixture.id("E1")));
    assert_card_visible(&override_snap, &fixture, "K");
    assert_card_visible(&override_snap, &fixture, "E7");
    assert_card_title(&override_snap, &fixture, "A", "storage: graph snapshots (working)");
    assert_not_read_only(&override_snap);

    // history-reset-base restores base_commit and brings B/E1 removed cards back.
    let mut events = baseline_events(&fixture);
    events.push(json!({
        "t": 0.4,
        "type": "secondary-click",
        "key": main_row_key
    }));
    events.push(json!({
        "t": 0.6,
        "type": "tap",
        "key": "history-reset-base",
        "wait_s": WAIT_S
    }));
    events.push(json!({
        "t": 0.8,
        "type": "move",
        "key": format!("card-{}", fixture.id("B")),
        "wait_s": WAIT_S
    }));
    events.push(json!({"t": 0.9, "type": "move", "key": "history-overlay"}));
    let reset_tree = script_tree(
        &scratch,
        fixture.root(),
        "base-reset",
        events,
        SIZE_LARGE,
        false,
    );
    let reset_snap = snapshot(&reset_tree);

    assert_key(&reset_snap, &base_row_key);
    assert_aligned_with_row(&reset_snap, "replay-base-main", &base_row_key);
    assert_card_visible(&reset_snap, &fixture, "B");
    assert_card_visible(&reset_snap, &fixture, "E1");
    assert_card_visible(&reset_snap, &fixture, "K");
    assert_card_visible(&reset_snap, &fixture, "E7");
}

// ---------------------------------------------------------------------------
// 6. Multi-branch accumulated union and toggling a branch off
// ---------------------------------------------------------------------------

#[test]
fn selected_branches_accumulate_marks_and_toggling_off_clears_them() {
    let fixture = GitFixture::new();
    let scratch = TempDir::new("stage4b-multi-branch");
    let c_id = fixture.id("C").to_string();

    // Feature selected then main made primary again: both selected, C is
    // marked changed only because feature contributes it to the union.
    let mut events = baseline_events(&fixture);
    events.push(json!({"t": 0.4, "type": "tap", "key": "vcs-branch-feature"}));
    events.push(json!({
        "t": 0.5,
        "type": "move",
        "key": format!("card-{}", fixture.id("H")),
        "wait_s": WAIT_S
    }));
    events.push(json!({"t": 0.6, "type": "tap", "key": "vcs-branch-main"}));
    events.push(json!({
        "t": 0.7,
        "type": "move",
        "key": format!("card-{}", fixture.id("K")),
        "wait_s": WAIT_S
    }));
    events.extend(search_select_events(0.8, &c_id));
    events.push(json!({"t": 2.8, "type": "mark", "name": "union"}));
    let union_tree = script_tree(
        &scratch,
        fixture.root(),
        "union",
        events,
        SIZE_LARGE,
        true,
    );
    let union = snapshot(&union_tree);

    assert_key(&union, "replay-handle-main");
    assert_key(&union, "replay-handle-feature");
    assert_aligned_with_row(&union, "replay-handle-main", "vcs-worktree-row");
    assert_aligned_with_row(
        &union,
        "replay-handle-feature",
        &format!("vcs-row-{}", short(&fixture.feature_commit)),
    );
    assert_card_visible(&union, &fixture, "K");
    assert_card_visible(&union, &fixture, "E7");
    assert_card_visible(&union, &fixture, "C");
    let details_c = texts_under_key(&union, "inspector-details").join(" ");
    assert!(
        details_c.contains(&c_id) || details_c.contains("schema: canonical json"),
        "C must be selected in the inspector, got {details_c:?}"
    );
    assert_mark_text(&union, "~ changed");

    // Toggling feature off removes its handle and C's mark returns to unmarked.
    let mut events = baseline_events(&fixture);
    events.push(json!({"t": 0.4, "type": "tap", "key": "vcs-branch-feature"}));
    events.push(json!({
        "t": 0.5,
        "type": "move",
        "key": format!("card-{}", fixture.id("H")),
        "wait_s": WAIT_S
    }));
    events.push(json!({"t": 0.6, "type": "tap", "key": "vcs-branch-main"}));
    events.push(json!({
        "t": 0.7,
        "type": "move",
        "key": format!("card-{}", fixture.id("K")),
        "wait_s": WAIT_S
    }));
    events.push(json!({"t": 0.8, "type": "tap", "key": "vcs-branch-feature"}));
    events.extend(search_select_events(0.9, &c_id));
    events.push(json!({"t": 2.5, "type": "mark", "name": "deselected"}));
    let off_tree = script_tree(
        &scratch,
        fixture.root(),
        "feature-off",
        events,
        SIZE_LARGE,
        true,
    );
    let off = snapshot(&off_tree);

    assert_key(&off, "replay-handle-main");
    assert_no_key(&off, "replay-handle-feature");
    assert_no_key(&off, "history-readonly");
    assert_card_visible(&off, &fixture, "C");
    let details_c = texts_under_key(&off, "inspector-details").join(" ");
    assert!(
        details_c.contains(&c_id) || details_c.contains("schema: canonical json"),
        "C must be selected in the inspector after deselecting feature, got {details_c:?}"
    );
    assert_no_mark_text(&off);
}

// ---------------------------------------------------------------------------
// 7. Layout and visibility hold at both viewports
// ---------------------------------------------------------------------------

#[test]
fn overlay_rows_gutters_handles_and_accumulated_cards_fit_both_viewports() {
    let fixture = GitFixture::new();
    let scratch = TempDir::new("stage4b-layout");
    let commits: Vec<String> = fixture
        .git(&["log", "--all", "--format=%H"])
        .lines()
        .map(str::to_string)
        .collect();

    for size in [SIZE_LARGE, SIZE_SMALL] {
        let tree = script_tree(
            &scratch,
            fixture.root(),
            &format!("layout-{size}"),
            baseline_events(&fixture),
            size,
            false,
        );
        let snap = snapshot(&tree);
        let overlay = assert_key(&snap, "history-overlay").rect;
        assert!(
            overlay.w > 100.0 && overlay.h > 100.0,
            "history overlay must be usable at {size}: {:?}",
            overlay
        );

        // Added and removed cards stay visible and inside the window.
        for name in ["B", "E1", "K", "E7", "F", "G", "E3"] {
            assert_card_visible(&snap, &fixture, name);
            let card = element(&snap, &format!("card-{}", fixture.id(name))).rect;
            assert!(
                card.x >= -2.0
                    && card.y >= -2.0
                    && card.right() <= snap.viewport.0 + 2.0
                    && card.bottom() <= snap.viewport.1 + 2.0,
                "card {name} must stay inside the window at {size}: card {:?}, viewport {:?}",
                card,
                snap.viewport
            );
        }

        // Every row, gutter and branch head stays inside the overlay, and row
        // text does not overflow the overlay bounds.
        assert_inside_overlay(&snap, "vcs-graph", &overlay);
        for commit in &commits {
            let short = short(commit);
            let row_key = format!("vcs-row-{short}");
            let gutter_key = format!("vcs-gutter-{short}");
            assert_inside_overlay(&snap, &row_key, &overlay);
            assert_inside_overlay(&snap, &gutter_key, &overlay);
            let row = element(&snap, &row_key);
            let prefix = format!("{}/", row.path);
            for child in &snap.elements {
                if child.path.starts_with(&prefix) && child.text.is_some() {
                    assert!(
                        child.rect.w > 0.0 && child.rect.h > 0.0,
                        "row text child {:?} must have a nonzero rect at {size}",
                        child.path
                    );
                    assert!(
                        overlay.contains(&child.rect, 2.0),
                        "row text at {:?} overflows history-overlay at {size}: text {:?}, overlay {:?}",
                        child.path,
                        child.rect,
                        overlay
                    );
                }
            }
        }
        for (branch, head) in [
            ("main", &fixture.main_commit),
            ("feature", &fixture.feature_commit),
            ("other", &fixture.other_commit),
        ] {
            let branch_key = format!("vcs-branch-{branch}");
            assert_inside_overlay(&snap, &branch_key, &overlay);
            assert_aligned_with_row(
                &snap,
                &branch_key,
                &format!("vcs-row-{}", short(head)),
            );
        }
        assert_inside_overlay(&snap, "vcs-worktree-row", &overlay);
        assert_inside_overlay(&snap, "vcs-gutter-worktree", &overlay);
        assert_inside_overlay(&snap, "replay-handle-main", &overlay);
        assert_inside_overlay(&snap, "replay-base-main", &overlay);
        assert_aligned_with_row(&snap, "replay-handle-main", "vcs-worktree-row");
        assert_aligned_with_row(
            &snap,
            "replay-base-main",
            &format!("vcs-row-{}", short(&fixture.base_commit)),
        );
    }
}
