//! Stage 4B judge tests: adversarial edge cases for the VCS graph overlay,
//! replay handles/base markers under scrolling, jj rows, historical expansion
//! and accumulated provenance text diffs.

mod common;
mod stage1b_support;

use std::path::Path;
use std::process::Command;
use std::time::Duration;

use common::{
    write_deccy_store, write_script, ConnectorSpec, DecisionSpec, GitFixture, Rect, TempDir,
    TreeSnapshot,
};
use serde_json::{json, Value};

const SIZE_LARGE: &str = "1440x900";
const WAIT_S: f64 = 4.0;
const TIMEOUT: Duration = Duration::from_secs(60);

fn script_tree(
    scratch: &TempDir,
    store: &Path,
    name: &str,
    events: Vec<Value>,
    realtime: bool,
) -> String {
    let script = Value::Array(events).to_string();
    let script_path = write_script(scratch, &format!("{name}.script.json"), &script);
    let tree_path = scratch.file(&format!("{name}.tree.json"));
    let script_arg = script_path.to_str().expect("utf-8 script path").to_string();
    let mut extra = vec!["--script", script_arg.as_str()];
    if realtime {
        extra.push("--realtime");
    }
    stage1b_support::gui_tree_bounded(&tree_path, store, SIZE_LARGE, &extra, TIMEOUT)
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

fn element<'a>(s: &'a TreeSnapshot, key: &str) -> &'a common::TreeElement {
    s.element_by_key(key)
        .unwrap_or_else(|| panic!("expected keyed element {key:?}"))
}

fn short(id: &str) -> String {
    id.chars().take(8).collect()
}

fn center_y(rect: &Rect) -> f32 {
    rect.y + rect.h * 0.5
}

fn rects_overlap(a: &Rect, b: &Rect) -> bool {
    a.x < b.right() && a.right() > b.x && a.y < b.bottom() && a.bottom() > b.y
}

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

/// A linear git repo with `commits` commits (newest first returned) holding a
/// tiny deccy store.
fn linear_git_repo(commits: usize) -> (TempDir, std::path::PathBuf, Vec<String>) {
    assert!(commits >= 1);
    let temp = TempDir::new("stage4b-judge-linear");
    let root = temp.path().to_path_buf();
    let id = "zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz";
    write_deccy_store(
        &root,
        &[DecisionSpec {
            id: id.to_string(),
            kind_type: "text".to_string(),
            title: "linear decision".to_string(),
            rationale: "// linear\n".to_string(),
            claim_path: "artifacts/claims/linear.md".to_string(),
            claim_content: "// linear\n".to_string(),
        }],
        &[],
    );
    git_in(&root, &["init", "-q", "-b", "main"]);
    git_in(&root, &["config", "user.name", "stage4b judge"]);
    git_in(&root, &["config", "user.email", "judge@example.com"]);
    git_in(&root, &["config", "commit.gpgsign", "false"]);
    git_in(&root, &["add", "-A"]);
    git_in(&root, &["commit", "-q", "-m", "base commit"]);
    for index in 1..commits {
        git_in(
            &root,
            &[
                "commit",
                "-q",
                "--allow-empty",
                "-m",
                &format!("linear commit {index}"),
            ],
        );
    }
    let ids = git_in(&root, &["log", "--all", "--format=%H"])
        .lines()
        .map(str::to_string)
        .collect();
    (temp, root, ids)
}

fn jj_available() -> bool {
    Command::new("jj")
        .arg("--version")
        .output()
        .map(|output| output.status.success())
        .unwrap_or(false)
}

fn jj_in(root: &Path, args: &[&str]) -> String {
    let out = Command::new("jj")
        .current_dir(root)
        .env("JJ_CONFIG", "/dev/null")
        .args([
            "--config",
            "user.name=stage4b judge",
            "--config",
            "user.email=judge@example.com",
        ])
        .args(args)
        .output()
        .expect("run jj");
    assert!(
        out.status.success(),
        "jj {args:?} failed in {}:\nstdout: {}\nstderr: {}",
        root.display(),
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

struct JjFixture {
    _temp: TempDir,
    root: std::path::PathBuf,
    head_commit: String,
    first_commit: String,
    first_change: String,
}

fn jj_fixture() -> Option<JjFixture> {
    if !jj_available() {
        return None;
    }
    let temp = TempDir::new("stage4b-judge-jj");
    let root = temp.path().to_path_buf();
    let id = "zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz";
    write_deccy_store(
        &root,
        &[DecisionSpec {
            id: id.to_string(),
            kind_type: "text".to_string(),
            title: "jj decision".to_string(),
            rationale: "// jj\n".to_string(),
            claim_path: "artifacts/claims/jj.md".to_string(),
            claim_content: "// jj\n".to_string(),
        }],
        &[],
    );
    jj_in(&root, &["git", "init"]);
    jj_in(&root, &["commit", "-m", "jj first commit"]);
    // A real bookmark so the listing wait target exists independently of row keys.
    jj_in(&root, &["bookmark", "create", "main", "-r", "@-"]);
    let head_commit = jj_in(&root, &["log", "-r", "@", "--no-graph", "-T", "commit_id"]);
    let first_commit = jj_in(&root, &["log", "-r", "@-", "--no-graph", "-T", "commit_id"]);
    let first_change = jj_in(&root, &["log", "-r", "@-", "--no-graph", "-T", "change_id"]);
    Some(JjFixture {
        _temp: temp,
        root,
        head_commit,
        first_commit,
        first_change,
    })
}

// ---------------------------------------------------------------------------
// 1. Replay layers under scrolling on a long history
// ---------------------------------------------------------------------------

#[test]
fn replay_markers_and_handle_do_not_pin_over_the_worktree_row_when_scrolled_out() {
    let (temp, root, commits) = linear_git_repo(40);
    let scratch = TempDir::new("stage4b-judge-scroll");
    let head_short = short(&commits[0]);
    let head_row = format!("vcs-row-{head_short}");

    // Focus the head commit (row 0), then scroll it far above the scroll port.
    let events = vec![
        json!({"t": 0.1, "type": "move", "key": head_row, "wait_s": WAIT_S}),
        json!({"t": 0.2, "type": "tap", "key": head_row, "wait_s": 1.0}),
        json!({"t": 0.3, "type": "move", "key": "history-overlay"}),
        json!({"t": 0.4, "type": "wheel", "key": "vcs-scroll", "dy": -400}),
        json!({"t": 0.5, "type": "move", "key": "history-overlay"}),
        json!({"t": 0.6, "type": "mark", "name": "scrolled"}),
    ];
    let tree = script_tree(&scratch, root.as_path(), "scroll-focus", events, false);
    let snap = snapshot(&tree);

    let worktree = assert_rect(&snap, "vcs-worktree-row");
    let handle = assert_rect(&snap, "replay-handle-main");
    assert!(
        !rects_overlap(&handle, &worktree),
        "a focus handle whose row scrolled out of view must scroll/clip with its row, \
         not pin over the worktree row: handle {:?}, worktree {:?}",
        handle,
        worktree
    );

    // Base override to the head row, then scroll it out: the base marker must
    // likewise not be clamped over the worktree row.
    let events = vec![
        json!({"t": 0.1, "type": "move", "key": head_row, "wait_s": WAIT_S}),
        json!({"t": 0.2, "type": "secondary-click", "key": head_row, "wait_s": 1.0}),
        json!({"t": 0.3, "type": "move", "key": "history-overlay"}),
        json!({"t": 0.4, "type": "wheel", "key": "vcs-scroll", "dy": -400}),
        json!({"t": 0.5, "type": "move", "key": "history-overlay"}),
    ];
    let tree = script_tree(&scratch, root.as_path(), "scroll-base", events, false);
    let snap = snapshot(&tree);
    let worktree = assert_rect(&snap, "vcs-worktree-row");
    let base = assert_rect(&snap, "replay-base-main");
    assert!(
        !rects_overlap(&base, &worktree),
        "a base marker whose row scrolled out of view must scroll/clip with its row, \
         not pin over the worktree row: base {:?}, worktree {:?}",
        base,
        worktree
    );
    drop(temp);
}

fn assert_rect(s: &TreeSnapshot, key: &str) -> Rect {
    element(s, key).rect
}

#[test]
fn replay_base_marker_and_track_are_clipped_to_the_overlay_on_long_history() {
    let (_temp, root, _commits) = linear_git_repo(40);
    let scratch = TempDir::new("stage4b-judge-clip");
    // Wait for listing via the branch head label (independent of row keys).
    let events = vec![
        json!({"t": 0.1, "type": "move", "key": "vcs-branch-main", "wait_s": WAIT_S}),
        json!({"t": 0.2, "type": "move", "key": "history-overlay"}),
    ];
    let tree = script_tree(&scratch, root.as_path(), "clip", events, false);
    let snap = snapshot(&tree);
    let overlay = assert_rect(&snap, "history-overlay");
    let base = assert_rect(&snap, "replay-base-main");
    assert!(
        overlay.contains(&base, 2.0),
        "the base marker must be clipped/positioned inside history-overlay: base {:?}, overlay {:?}",
        base,
        overlay
    );
    let track = assert_rect(&snap, "replay-track-main");
    assert!(
        overlay.contains(&track, 2.0),
        "the replay track must be clipped inside history-overlay: track {:?}, overlay {:?}",
        track,
        overlay
    );
}

// ---------------------------------------------------------------------------
// 2. jj rows and the working-copy `@` row
// ---------------------------------------------------------------------------

#[test]
fn jj_rows_are_keyed_by_commit_revision_and_label_change_id_and_subject() {
    let Some(fixture) = jj_fixture() else {
        return;
    };
    let scratch = TempDir::new("stage4b-judge-jj-keys");
    let events = vec![
        json!({"t": 0.1, "type": "move", "key": "vcs-branch-main", "wait_s": WAIT_S}),
        json!({"t": 0.2, "type": "move", "key": "history-overlay"}),
    ];
    let tree = script_tree(&scratch, fixture.root.as_path(), "jj-keys", events, false);
    let snap = snapshot(&tree);

    let first_row_key = format!("vcs-row-{}", short(&fixture.first_commit));
    let row = snap.element_by_key(&first_row_key).unwrap_or_else(|| {
        let rows: Vec<String> = snap
            .elements
            .iter()
            .filter_map(|element| element.key.clone().filter(|key| key.starts_with("vcs-row-")))
            .collect();
        panic!(
            "jj row key must be the commit revision ({first_row_key:?}); got {rows:?} \
             (change id is {:?})",
            short(&fixture.first_change)
        )
    });
    let prefix = format!("{}/", row.path);
    let row_text = snap
        .elements
        .iter()
        .filter(|element| element.path.starts_with(&prefix) || element.path == row.path)
        .filter_map(|element| element.text.clone())
        .collect::<Vec<_>>()
        .join(" ");
    assert!(
        row_text.contains(&short(&fixture.first_change)),
        "jj row must show the 8-char change id {:?}, got {row_text:?}",
        short(&fixture.first_change)
    );
    assert!(
        row_text.contains("jj first commit"),
        "jj row must show its first description line, got {row_text:?}"
    );

    // The @ working-copy row is keyed by its revision too.
    let head_row_key = format!("vcs-row-{}", short(&fixture.head_commit));
    assert!(
        snap.element_by_key(&head_row_key).is_some(),
        "jj @ row must be keyed by its commit revision {head_row_key:?}"
    );
}

#[test]
fn jj_at_row_click_focuses_working_tree_not_a_read_only_revision() {
    let Some(fixture) = jj_fixture() else {
        return;
    };
    let scratch = TempDir::new("stage4b-judge-jj-at");
    let base_events = vec![
        json!({"t": 0.1, "type": "move", "key": "vcs-branch-main", "wait_s": WAIT_S}),
        json!({"t": 0.2, "type": "move", "key": "history-overlay"}),
    ];
    let baseline_tree = script_tree(
        &scratch,
        fixture.root.as_path(),
        "jj-at-base",
        base_events.clone(),
        false,
    );
    let baseline = snapshot(&baseline_tree);
    // The @ row is the topmost revision row.
    let top_row = baseline
        .elements
        .iter()
        .filter(|element| {
            element
                .key
                .as_deref()
                .is_some_and(|key| key.starts_with("vcs-row-"))
        })
        .min_by(|a, b| a.rect.y.partial_cmp(&b.rect.y).unwrap())
        .expect("jj listing must render rows")
        .rect;
    let mut events = base_events;
    events.push(json!({
        "t": 0.3,
        "type": "tap",
        "x": top_row.x + 40.0,
        "y": center_y(&top_row),
        "wait_s": 1.0
    }));
    events.push(json!({"t": 0.4, "type": "move", "key": "history-overlay"}));
    events.push(json!({"t": 0.5, "type": "mark", "name": "at"}));
    let tree = script_tree(&scratch, fixture.root.as_path(), "jj-at", events, false);
    let snap = snapshot(&tree);
    assert!(
        snap.element_by_key("history-readonly").is_none(),
        "the revision read-only indicator must stay removed"
    );
    let joined = texts(&snap).join("\n").to_lowercase();
    assert!(
        !joined.contains("read-only") && !joined.contains("read only"),
        "jj @ row click must not paint a read-only warning"
    );
    assert!(
        snap.element_by_key("replay-handle-HEAD").is_some()
            || snap.element_by_key("replay-handle-main").is_some(),
        "the current jj branch keeps a replay handle"
    );
}

// ---------------------------------------------------------------------------
// 3. Historical focus expansion semantics
// ---------------------------------------------------------------------------

#[test]
fn historical_focus_respects_collapsed_expansion_for_unmarked_nodes() {
    let fixture = GitFixture::new();
    let scratch = TempDir::new("stage4b-judge-hist-expand");
    let main_row = format!("vcs-row-{}", short(&fixture.main_commit));
    let mut events = baseline_events(&fixture);
    events.push(json!({"t": 0.4, "type": "tap", "key": main_row, "wait_s": 1.0}));
    // Wait for the historical snapshot/result and a stable root card.
    events.push(json!({
        "t": 0.5,
        "type": "move",
        "key": format!("card-{}", fixture.id("C")),
        "wait_s": WAIT_S
    }));
    events.push(json!({"t": 0.6, "type": "move", "key": "history-overlay"}));
    let tree = script_tree(&scratch, fixture.root().to_path_buf().as_path(), "hist-expand", events, false);
    let snap = snapshot(&tree);

    assert_key_exists(&snap, "history-return-working-tree");
    assert!(!texts(&snap).join(" ").to_lowercase().contains("read-only"));
    assert_key_exists(&snap, &format!("card-{}", fixture.id("C")));
    assert!(
        snap.element_by_key(&format!("card-{}", fixture.id("D"))).is_none(),
        "a historical focus snapshot must still respect the collapsed expansion for \
         unmarked nodes: D is unmarked and not a root, so it must stay hidden"
    );
}

fn assert_key_exists(s: &TreeSnapshot, key: &str) {
    assert!(
        s.element_by_key(key).is_some(),
        "expected key {key:?}; keys: {:?}",
        s.elements
            .iter()
            .filter_map(|element| element.key.clone())
            .collect::<Vec<_>>()
    );
}

// ---------------------------------------------------------------------------
// 4. Accumulated provenance text diffs
// ---------------------------------------------------------------------------

#[test]
fn working_tree_claim_click_opens_accumulated_provenance_text_diff() {
    let fixture = GitFixture::new();
    let scratch = TempDir::new("stage4b-judge-claim-worktree");
    let claim_path = fixture
        .claim_path(fixture.id("A"))
        .expect("A has a claim path")
        .to_string();
    let mut events = baseline_events(&fixture);
    events.extend(search_select_events(0.4, fixture.id("A")));
    events.push(json!({
        "t": 1.1,
        "type": "tap",
        "key": format!("claim-{claim_path}"),
        "wait_s": 3.0
    }));
    events.push(json!({"t": 1.2, "type": "mark", "name": "text"}));
    let tree = script_tree(&scratch, fixture.root(), "claim-worktree", events, false);
    let snap = snapshot(&tree);
    assert!(
        snap.element_by_key("diff-text-pane").is_some(),
        "clicking a changed claim in the normal accumulated view must open the \
         provenance text diff (base -> working tree); keys: {:?}",
        snap.elements
            .iter()
            .filter_map(|element| element.key.clone())
            .collect::<Vec<_>>()
    );
    let joined = texts(&snap).join("\n");
    assert!(
        joined.contains("// A base"),
        "provenance diff must include base-side bytes, got:\n{joined}"
    );
    assert!(
        joined.contains("// A working"),
        "provenance diff must include working-side bytes, got:\n{joined}"
    );
    assert!(
        !joined.contains("// A main 2"),
        "provenance diff must use the accumulated base -> focus sides, not a single-edge snapshot"
    );
}

#[test]
fn historical_claim_click_opens_base_to_focus_text_diff() {
    let fixture = GitFixture::new();
    let scratch = TempDir::new("stage4b-judge-claim-hist");
    let claim_path = fixture
        .claim_path(fixture.id("A"))
        .expect("A has a claim path")
        .to_string();
    let main_row = format!("vcs-row-{}", short(&fixture.main_commit));
    let mut events = baseline_events(&fixture);
    events.push(json!({"t": 0.4, "type": "tap", "key": main_row, "wait_s": 1.0}));
    events.push(json!({
        "t": 0.5,
        "type": "move",
        "key": format!("card-{}", fixture.id("C")),
        "wait_s": WAIT_S
    }));
    events.extend(search_select_events(0.7, fixture.id("A")));
    events.push(json!({
        "t": 1.4,
        "type": "tap",
        "key": format!("claim-{claim_path}"),
        "wait_s": 3.0
    }));
    events.push(json!({"t": 1.5, "type": "mark", "name": "text"}));
    let tree = script_tree(&scratch, fixture.root(), "claim-hist", events, false);
    let snap = snapshot(&tree);
    assert_key_exists(&snap, "diff-text-pane");
    let joined = texts(&snap).join("\n");
    assert!(
        joined.contains("// A base"),
        "historical provenance diff must include base bytes, got:\n{joined}"
    );
    assert!(
        joined.contains("// A main 2"),
        "historical provenance diff must include the focused revision bytes, got:\n{joined}"
    );
    assert!(
        !joined.contains("// A working"),
        "historical provenance diff must not leak working-tree bytes"
    );
    assert_key_exists(&snap, "diff-text-close");
}

// ---------------------------------------------------------------------------
// 5. `[` / `]` replay stepping
// ---------------------------------------------------------------------------

#[test]
fn bracket_keys_step_the_primary_replay_focus_into_and_out_of_history() {
    let fixture = GitFixture::new();
    let scratch = TempDir::new("stage4b-judge-step");
    let main_row = format!("vcs-row-{}", short(&fixture.main_commit));
    let mut events = baseline_events(&fixture);
    events.push(json!({"t": 0.4, "type": "key", "name": "["}));
    events.push(json!({
        "t": 0.5,
        "type": "move",
        "key": format!("card-{}", fixture.id("C")),
        "wait_s": WAIT_S
    }));
    events.push(json!({"t": 0.6, "type": "move", "key": "history-overlay"}));
    let tree = script_tree(&scratch, fixture.root(), "step-prev", events, false);
    let snap = snapshot(&tree);
    assert_key_exists(&snap, "history-return-working-tree");
    assert!(!texts(&snap).join(" ").to_lowercase().contains("read-only"));
    assert_key_exists(&snap, &main_row);
    let handle = assert_rect(&snap, "replay-handle-main");
    let row = element(&snap, &main_row).rect;
    assert!(
        (center_y(&handle) - center_y(&row)).abs() <= row.h,
        "`[` must move the focus handle to the main head row: handle {:?}, row {:?}",
        handle,
        row
    );

    let mut events = baseline_events(&fixture);
    events.push(json!({"t": 0.4, "type": "key", "name": "["}));
    events.push(json!({"t": 0.5, "type": "key", "name": "]"}));
    events.push(json!({"t": 0.6, "type": "move", "key": "history-overlay"}));
    let tree = script_tree(&scratch, fixture.root(), "step-next", events, false);
    let snap = snapshot(&tree);
    assert!(
        snap.element_by_key("history-return-working-tree").is_none(),
        "`]` must return the focus to the working tree (no historical return action)"
    );
    let handle = assert_rect(&snap, "replay-handle-main");
    let worktree = assert_rect(&snap, "vcs-worktree-row");
    assert!(
        (center_y(&handle) - center_y(&worktree)).abs() <= worktree.h,
        "`]` must return the focus handle to the working-tree row: handle {:?}, row {:?}",
        handle,
        worktree
    );
}

// ---------------------------------------------------------------------------
// 6. Temporary history reveal must not leak stale expansions
// ---------------------------------------------------------------------------

fn child_texts(s: &TreeSnapshot, key: &str) -> Vec<String> {
    let el = element(s, key);
    let prefix = format!("{}/", el.path);
    let mut out = Vec::new();
    if let Some(text) = &el.text {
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

#[test]
fn historical_reveal_is_temporary_and_does_not_leak_stale_unmarked_nodes() {
    let fixture = GitFixture::new();
    let scratch = TempDir::new("stage4b-judge-reveal-leak");

    let baseline_tree = script_tree(
        &scratch,
        fixture.root(),
        "reveal-baseline",
        baseline_events(&fixture),
        false,
    );
    let baseline = snapshot(&baseline_tree);
    let d_key = format!("card-{}", fixture.id("D"));
    let e2_key = format!("card-{}", fixture.id("E2"));
    assert!(
        baseline.element_by_key(&d_key).is_none(),
        "D is unmarked and collapsed in the default working-tree view"
    );
    assert!(
        baseline.element_by_key(&e2_key).is_none(),
        "E2 is unmarked and collapsed in the default working-tree view"
    );

    // Focus `other` (historical): revealing its removed D/E2 ancestors
    // temporarily expands C. Deselecting `other` returns to the primary main
    // working tree, where D/E2 are unmarked and the temporary reveal must be
    // restored so base expansion stays untouched.
    let mut events = baseline_events(&fixture);
    events.push(json!({
        "t": 0.4,
        "type": "tap",
        "key": "vcs-branch-other",
        "wait_s": 1.0
    }));
    events.push(json!({
        "t": 0.6,
        "type": "move",
        "key": format!("card-{}", fixture.id("J")),
        "wait_s": WAIT_S
    }));
    events.push(json!({
        "t": 0.7,
        "type": "tap",
        "key": "vcs-branch-other",
        "wait_s": 0.5
    }));
    events.push(json!({"t": 0.8, "type": "move", "key": "history-overlay"}));
    let after_tree = script_tree(
        &scratch,
        fixture.root(),
        "reveal-after-return",
        events,
        true,
    );
    let after = snapshot(&after_tree);
    assert!(
        after.element_by_key(&d_key).is_none(),
        "temporary history reveal for `other` leaked into the working-tree view: \
         unmarked D stayed visible after returning to main with only main selected"
    );
    assert!(
        after.element_by_key(&e2_key).is_none(),
        "temporary history reveal for `other` leaked into the working-tree view: \
         unmarked E2 stayed visible after returning to main with only main selected"
    );
}

#[test]
fn history_revealed_card_expand_chip_can_collapse_it() {
    let fixture = GitFixture::new();
    let scratch = TempDir::new("stage4b-judge-auto-collapse");
    let chip_key = format!("expand-{}", fixture.id("B"));

    let baseline_tree = script_tree(
        &scratch,
        fixture.root(),
        "auto-collapse-baseline",
        baseline_events(&fixture),
        false,
    );
    let baseline = snapshot(&baseline_tree);
    assert_eq!(
        child_texts(&baseline, &chip_key),
        vec!["-".to_string()],
        "the history reveal expands B by default (chip shows '-')"
    );

    let mut events = baseline_events(&fixture);
    events.push(json!({
        "t": 0.4,
        "type": "tap",
        "key": chip_key,
        "wait_s": 0.5
    }));
    events.push(json!({"t": 0.5, "type": "move", "key": "history-overlay"}));
    let after_tree = script_tree(
        &scratch,
        fixture.root(),
        "auto-collapse-click",
        events,
        false,
    );
    let after = snapshot(&after_tree);
    assert_eq!(
        child_texts(&after, &chip_key),
        vec!["+".to_string()],
        "clicking the '-' expand chip on a history-revealed card must collapse it; \
         instead it stayed expanded because the temporary reveal cannot be overridden \
         and the click only mutates the untouched base expansion"
    );
}

// ---------------------------------------------------------------------------
// 7. Historical focus expansion of cards absent from the working tree
// ---------------------------------------------------------------------------

struct ChainFixture {
    _temp: TempDir,
    root: std::path::PathBuf,
    base_commit: String,
    _main_commit: String,
    r: String,
    x: String,
    y: String,
}

/// A linear git repo: the base commit holds R -> X -> Y (two connectors), and
/// the working-tree commit deletes X, Y and both connectors. Focusing the base
/// commit therefore displays X as an unmarked non-root card that no longer
/// exists in the working tree.
fn chain_git_repo() -> ChainFixture {
    let temp = TempDir::new("stage4b-judge-chain");
    let root = temp.path().to_path_buf();
    let r = "zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz".to_string();
    let x = "yyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyy".to_string();
    let y = "xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx".to_string();
    let rx = "wwwwwwwwwwwwwwwwwwwwwwwwwwwwwwww".to_string();
    let xy = "vvvvvvvvvvvvvvvvvvvvvvvvvvvvvvvv".to_string();
    let decision = |id: &str, title: &str| DecisionSpec {
        id: id.to_string(),
        kind_type: "text".to_string(),
        title: title.to_string(),
        rationale: format!("// {title}\n"),
        claim_path: format!("artifacts/claims/{id}.md"),
        claim_content: format!("// {title}\n"),
    };
    let connector = |id: &str, title: &str, tail: &str, head: &str| ConnectorSpec {
        id: id.to_string(),
        kind_type: "check".to_string(),
        title: title.to_string(),
        rationale: format!("// {title}\n"),
        claim_path: format!("artifacts/checks/{id}.md"),
        claim_content: format!("// {title}\n"),
        tail: vec![tail.to_string()],
        head: vec![head.to_string()],
    };
    write_deccy_store(
        &root,
        &[
            decision(&r, "root decision"),
            decision(&x, "middle decision"),
            decision(&y, "leaf decision"),
        ],
        &[
            connector(&rx, "root constrains middle", &r, &x),
            connector(&xy, "middle constrains leaf", &x, &y),
        ],
    );
    git_in(&root, &["init", "-q", "-b", "main"]);
    git_in(&root, &["config", "user.name", "stage4b judge"]);
    git_in(&root, &["config", "user.email", "judge@example.com"]);
    git_in(&root, &["config", "commit.gpgsign", "false"]);
    git_in(&root, &["add", "-A"]);
    git_in(&root, &["commit", "-q", "-m", "base: R -> X -> Y"]);
    let base_commit = git_in(&root, &["rev-parse", "HEAD"]);
    for gone in [&x, &y, &rx, &xy] {
        let _ = std::fs::remove_file(root.join(".deccy/nodes").join(format!("{gone}.json")));
        let _ = std::fs::remove_file(root.join(".deccy/rationale").join(format!("{gone}.md")));
    }
    git_in(&root, &["add", "-A"]);
    git_in(&root, &["commit", "-q", "-m", "main: delete X, Y and both connectors"]);
    let main_commit = git_in(&root, &["rev-parse", "HEAD"]);
    ChainFixture {
        _temp: temp,
        root,
        base_commit,
        _main_commit: main_commit,
        r,
        x,
        y,
    }
}

/// Baseline on the working tree, then focus the base commit and wait for its
/// snapshot to mount.
fn historical_chain_base_events(fixture: &ChainFixture) -> Vec<Value> {
    let base_row = format!("vcs-row-{}", short(&fixture.base_commit));
    vec![
        json!({
            "t": 0.1,
            "type": "move",
            "key": "vcs-branch-main",
            "wait_s": WAIT_S
        }),
        json!({
            "t": 0.2,
            "type": "move",
            "key": format!("card-{}", fixture.x),
            "wait_s": WAIT_S
        }),
        json!({"t": 0.3, "type": "move", "key": "history-overlay"}),
        json!({
            "t": 0.4,
            "type": "tap",
            "key": base_row,
            "wait_s": 1.0
        }),
        // While the base snapshot lands the canvas is empty; waiting for X to
        // mount ensures the historical model is actually displayed.
        json!({
            "t": 0.5,
            "type": "move",
            "key": format!("card-{}", fixture.x),
            "wait_s": WAIT_S
        }),
        json!({"t": 0.6, "type": "move", "key": "history-overlay"}),
    ]
}

#[test]
fn historical_focus_can_expand_an_unmarked_card_absent_from_the_working_tree() {
    let fixture = chain_git_repo();
    let scratch = TempDir::new("stage4b-judge-historical-expand-absent");
    let chip_key = format!("expand-{}", fixture.x);
    let y_card = format!("card-{}", fixture.y);

    let events = historical_chain_base_events(&fixture);
    let before_tree = script_tree(&scratch, &fixture.root, "chain-before", events.clone(), false);
    let before = snapshot(&before_tree);
    assert_key_exists(&before, "history-return-working-tree");
    assert!(!texts(&before).join(" ").to_lowercase().contains("read-only"));
    assert_key_exists(&before, &format!("card-{}", fixture.r));
    assert_key_exists(&before, &format!("card-{}", fixture.x));
    assert!(
        before.element_by_key(&y_card).is_none(),
        "leaf Y must stay hidden while middle X is collapsed in the historical snapshot"
    );
    assert_eq!(
        child_texts(&before, &chip_key),
        vec!["+".to_string()],
        "X is an unmarked collapsed card in the historical base snapshot"
    );

    let mut events = events;
    events.push(json!({
        "t": 0.7,
        "type": "tap",
        "key": chip_key,
        "wait_s": 1.0
    }));
    events.push(json!({"t": 0.8, "type": "move", "key": "history-overlay"}));
    let after_tree = script_tree(&scratch, &fixture.root, "chain-after", events, false);
    let after = snapshot(&after_tree);
    assert_eq!(
        child_texts(&after, &chip_key),
        vec!["-".to_string()],
        "expanding X on a historical snapshot must use the displayed model, \
         not the working-tree model where X no longer exists"
    );
    assert_key_exists(&after, &y_card);
}

#[test]
fn historical_focus_expand_all_expands_cards_absent_from_the_working_tree() {
    let fixture = chain_git_repo();
    let scratch = TempDir::new("stage4b-judge-historical-expand-all");
    let chip_key = format!("expand-{}", fixture.x);
    let y_card = format!("card-{}", fixture.y);

    let mut events = historical_chain_base_events(&fixture);
    events.push(json!({
        "t": 0.7,
        "type": "tap",
        "key": "actions-button",
        "wait_s": 0.3
    }));
    events.push(json!({
        "t": 0.8,
        "type": "tap",
        "key": "action-expand-all",
        "wait_s": 0.5
    }));
    events.push(json!({"t": 0.9, "type": "move", "key": "history-overlay"}));
    let tree = script_tree(&scratch, &fixture.root, "chain-expand-all", events, false);
    let snap = snapshot(&tree);
    assert_key_exists(&snap, &format!("card-{}", fixture.r));
    assert_eq!(
        child_texts(&snap, &chip_key),
        vec!["-".to_string()],
        "expand all on a historical snapshot must expand every expandable card in \
         the displayed snapshot, including a card no longer present in the working tree"
    );
    assert_key_exists(&snap, &y_card);
}

#[test]
fn collapsing_an_auto_revealed_parent_keeps_marked_removed_children_visible() {
    let fixture = GitFixture::new();
    let scratch = TempDir::new("stage4b-judge-collapse-parent");
    let c_chip = format!("expand-{}", fixture.id("C"));
    let d_card = format!("card-{}", fixture.id("D"));
    let e2_card = format!("card-{}", fixture.id("E2"));

    // Focus `other` (historical): its removed D/E2 cards are marked and the
    // temporary reveal expands C to expose them.
    let mut events = baseline_events(&fixture);
    events.push(json!({
        "t": 0.4,
        "type": "tap",
        "key": "vcs-branch-other",
        "wait_s": 1.0
    }));
    events.push(json!({
        "t": 0.6,
        "type": "move",
        "key": format!("card-{}", fixture.id("J")),
        "wait_s": WAIT_S
    }));
    events.push(json!({"t": 0.7, "type": "move", "key": "history-overlay"}));
    let before_tree = script_tree(
        &scratch,
        fixture.root(),
        "collapse-parent-before",
        events.clone(),
        false,
    );
    let before = snapshot(&before_tree);
    assert_eq!(child_texts(&before, &c_chip), vec!["-".to_string()]);
    assert_key_exists(&before, &d_card);
    assert_key_exists(&before, &e2_card);

    events.push(json!({
        "t": 0.8,
        "type": "tap",
        "key": c_chip,
        "wait_s": 0.5
    }));
    events.push(json!({"t": 0.9, "type": "move", "key": "history-overlay"}));
    let after_tree = script_tree(
        &scratch,
        fixture.root(),
        "collapse-parent-after",
        events,
        false,
    );
    let after = snapshot(&after_tree);
    assert_eq!(
        child_texts(&after, &c_chip),
        vec!["+".to_string()],
        "collapsing the auto-revealed parent C must flip its chip to '+'"
    );
    assert_key_exists(&after, &d_card);
    assert_key_exists(&after, &e2_card);
}


// ---------------------------------------------------------------------------
// 8. Historical-only expansion through the context menu and back to working
// ---------------------------------------------------------------------------

#[test]
fn historical_focus_context_menu_expands_and_collapses_absent_card() {
    let fixture = chain_git_repo();
    let scratch = TempDir::new("stage4b-judge-historical-menu");
    let chip_key = format!("expand-{}", fixture.x);
    let y_card = format!("card-{}", fixture.y);
    let x_card = format!("card-{}", fixture.x);

    let mut events = historical_chain_base_events(&fixture);
    events.push(json!({
        "t": 0.7,
        "type": "secondary-click",
        "key": x_card.clone(),
        "wait_s": 0.3
    }));
    events.push(json!({
        "t": 0.8,
        "type": "tap",
        "key": "card-menu-expand",
        "wait_s": 0.5
    }));
    events.push(json!({"t": 0.9, "type": "move", "key": "history-overlay"}));
    let expanded_tree = script_tree(&scratch, &fixture.root, "chain-menu-expand", events, false);
    let expanded = snapshot(&expanded_tree);
    assert_eq!(
        child_texts(&expanded, &chip_key),
        vec!["-".to_string()],
        "the card context menu must expand a historical-only card using the displayed model"
    );
    assert_key_exists(&expanded, &y_card);

    // Reopen the menu on the same historical card: it now offers collapse and
    // restoring the hidden child.
    let mut events = historical_chain_base_events(&fixture);
    events.push(json!({
        "t": 0.7,
        "type": "tap",
        "key": chip_key.clone(),
        "wait_s": 0.5
    }));
    events.push(json!({
        "t": 0.8,
        "type": "secondary-click",
        "key": x_card.clone(),
        "wait_s": 0.3
    }));
    events.push(json!({
        "t": 0.9,
        "type": "tap",
        "key": "card-menu-expand",
        "wait_s": 0.5
    }));
    events.push(json!({"t": 1.0, "type": "move", "key": "history-overlay"}));
    let collapsed_tree = script_tree(&scratch, &fixture.root, "chain-menu-collapse", events, false);
    let collapsed = snapshot(&collapsed_tree);
    assert_eq!(
        child_texts(&collapsed, &chip_key),
        vec!["+".to_string()],
        "the card context menu must collapse a historical-only card again"
    );
    assert!(
        collapsed.element_by_key(&y_card).is_none(),
        "collapsing the historical-only parent must hide its unmarked child"
    );
}

#[test]
fn historical_only_expansion_survives_returning_to_the_working_tree() {
    let fixture = chain_git_repo();
    let scratch = TempDir::new("stage4b-judge-return-expansion");
    let chip_key = format!("expand-{}", fixture.x);
    let y_card = format!("card-{}", fixture.y);

    let mut events = historical_chain_base_events(&fixture);
    events.push(json!({
        "t": 0.7,
        "type": "tap",
        "key": chip_key.clone(),
        "wait_s": 0.5
    }));
    events.push(json!({
        "t": 0.8,
        "type": "tap",
        "key": "history-return-working-tree",
        "wait_s": 1.0
    }));
    events.push(json!({
        "t": 0.9,
        "type": "move",
        "key": format!("card-{}", fixture.r),
        "wait_s": WAIT_S
    }));
    events.push(json!({"t": 1.0, "type": "move", "key": "history-overlay"}));
    let returned_tree = script_tree(&scratch, &fixture.root, "chain-return", events, false);
    let returned = snapshot(&returned_tree);
    assert_key_exists(&returned, &format!("card-{}", fixture.r));
    assert_key_exists(&returned, &format!("card-{}", fixture.x));
    assert_eq!(
        child_texts(&returned, &chip_key),
        vec!["-".to_string()],
        "returning to the working tree must keep the historical-only card's expansion state"
    );
    assert_key_exists(&returned, &y_card);

    // The expanded card can still be collapsed through the working-tree view.
    let mut events = historical_chain_base_events(&fixture);
    events.push(json!({
        "t": 0.7,
        "type": "tap",
        "key": chip_key.clone(),
        "wait_s": 0.5
    }));
    events.push(json!({
        "t": 0.8,
        "type": "tap",
        "key": "history-return-working-tree",
        "wait_s": 1.0
    }));
    events.push(json!({
        "t": 0.9,
        "type": "tap",
        "key": chip_key.clone(),
        "wait_s": 0.5
    }));
    events.push(json!({"t": 1.0, "type": "move", "key": "history-overlay"}));
    let toggled_tree = script_tree(&scratch, &fixture.root, "chain-return-toggle", events, false);
    let toggled = snapshot(&toggled_tree);
    assert_eq!(
        child_texts(&toggled, &chip_key),
        vec!["+".to_string()],
        "a card expanded on a historical snapshot must collapse normally after returning"
    );
}

struct CleanMainFixture {
    _temp: TempDir,
    root: std::path::PathBuf,
    feature_commit: String,
    r: String,
    x: String,
    y: String,
}

/// A linear chain R -> X -> Y on `main` with a clean working tree, plus a
/// `feature` branch whose commit changes Y. The main working-tree range has no
/// marks; focusing feature marks Y and reveals the R/X ancestors temporarily.
fn clean_main_feature_repo() -> CleanMainFixture {
    let temp = TempDir::new("stage4b-judge-clean-main");
    let root = temp.path().to_path_buf();
    let r = "zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz".to_string();
    let x = "yyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyy".to_string();
    let y = "xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx".to_string();
    let rx = "wwwwwwwwwwwwwwwwwwwwwwwwwwwwwwww".to_string();
    let xy = "vvvvvvvvvvvvvvvvvvvvvvvvvvvvvvvv".to_string();
    let decision = |id: &str, title: &str, rationale: &str| DecisionSpec {
        id: id.to_string(),
        kind_type: "text".to_string(),
        title: title.to_string(),
        rationale: format!("// {rationale}\n"),
        claim_path: format!("artifacts/claims/{id}.md"),
        claim_content: format!("// {rationale}\n"),
    };
    let connector = |id: &str, title: &str, tail: &str, head: &str| ConnectorSpec {
        id: id.to_string(),
        kind_type: "check".to_string(),
        title: title.to_string(),
        rationale: format!("// {title}\n"),
        claim_path: format!("artifacts/checks/{id}.md"),
        claim_content: format!("// {title}\n"),
        tail: vec![tail.to_string()],
        head: vec![head.to_string()],
    };
    write_deccy_store(
        &root,
        &[
            decision(&r, "root decision", "root"),
            decision(&x, "middle decision", "middle"),
            decision(&y, "leaf decision", "leaf"),
        ],
        &[
            connector(&rx, "root constrains middle", &r, &x),
            connector(&xy, "middle constrains leaf", &x, &y),
        ],
    );
    git_in(&root, &["init", "-q", "-b", "main"]);
    git_in(&root, &["config", "user.name", "stage4b judge"]);
    git_in(&root, &["config", "user.email", "judge@example.com"]);
    git_in(&root, &["config", "commit.gpgsign", "false"]);
    git_in(&root, &["add", "-A"]);
    git_in(&root, &["commit", "-q", "-m", "base: R -> X -> Y"]);
    git_in(&root, &["checkout", "-q", "-b", "feature"]);
    write_deccy_store(
        &root,
        &[
            decision(&r, "root decision", "root"),
            decision(&x, "middle decision", "middle"),
            decision(&y, "leaf decision feature", "leaf feature"),
        ],
        &[
            connector(&rx, "root constrains middle", &r, &x),
            connector(&xy, "middle constrains leaf", &x, &y),
        ],
    );
    git_in(&root, &["add", "-A"]);
    git_in(&root, &["commit", "-q", "-m", "feature: change leaf"]);
    let feature_commit = git_in(&root, &["rev-parse", "HEAD"]);
    git_in(&root, &["checkout", "-q", "main"]);
    CleanMainFixture {
        _temp: temp,
        root,
        feature_commit,
        r,
        x,
        y,
    }
}

#[test]
fn returning_to_markless_working_tree_clears_the_temporary_historical_reveal() {
    let fixture = clean_main_feature_repo();
    let scratch = TempDir::new("stage4b-judge-clean-return");
    let feature_row_key = format!("vcs-row-{}", short(&fixture.feature_commit));
    let x_card = format!("card-{}", fixture.x);
    let y_card = format!("card-{}", fixture.y);

    let mut events = vec![
        json!({"t": 0.1, "type": "move", "key": "vcs-branch-main", "wait_s": WAIT_S}),
        // Focus feature: its range changes Y, so the temporary reveal expands
        // ancestors R and X to expose the marked leaf.
        json!({
            "t": 0.3,
            "type": "tap",
            "key": "vcs-branch-feature",
            "wait_s": 0.5
        }),
        // Wait for feature's changed leaf Y to mount (its reveal also mounts
        // the ancestors R and X and sets the temporary history reveal).
        json!({
            "t": 0.4,
            "type": "move",
            "key": format!("card-{}", fixture.y),
            "wait_s": WAIT_S
        }),
        json!({
            "t": 0.5,
            "type": "move",
            "key": feature_row_key,
            "wait_s": 0.1
        }),
        // Deselect feature again, returning to the primary main working tree,
        // whose range has no marks at all.
        json!({
            "t": 0.6,
            "type": "tap",
            "key": "vcs-branch-feature",
            "wait_s": 1.0
        }),
        json!({
            "t": 0.7,
            "type": "move",
            "key": format!("card-{}", fixture.r),
            "wait_s": WAIT_S
        }),
        json!({"t": 0.8, "type": "move", "key": "history-overlay"}),
    ];
    events.push(json!({"t": 0.9, "type": "mark", "name": "clean"}));
    let tree = script_tree(&scratch, &fixture.root, "clean-return", events, false);
    let snap = snapshot(&tree);
    assert_key_exists(&snap, &format!("card-{}", fixture.r));
    assert!(
        snap.element_by_key(&x_card).is_none(),
        "the temporary historical reveal must be cleared after returning to a \
         markless working-tree range; unmarked X leaked from feature's reveal"
    );
    assert!(
        snap.element_by_key(&y_card).is_none(),
        "the temporary historical reveal must be cleared after returning to a \
         markless working-tree range; unmarked Y leaked from feature's reveal"
    );
}
