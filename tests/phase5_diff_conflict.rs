//! Phase 5 acceptance: diff and conflict modes.
//!
//! These tests drive the real binary headlessly (Rune's `--tree`/`--script`
//! tooling flags) against small temporary stores and real temporary git
//! repositories, then read the emitted element tree as JSON. They encode
//! behaviour, not styling: entering/leaving the modes, listing revisions,
//! choosing sides, the graph overlay, opening a text diff, taking a conflict
//! side, merging by region and marking a manually edited file resolved.
//!
//! Stable keys this phase must provide (used as the contract by these tests):
//!
//! Diff mode
//! - `diff-mode`                          root of the diff left pane
//! - `diff-side-from`, `diff-side-to`       the From/To marker toggles
//! - `diff-history-working-tree`           the pinned working-tree history row
//! - `diff-history-row-<rev8>`             one history row per listed revision
//! - `diff-mark-changed-<id>`              overlay mark on a changed card
//!                                         (`diff-mark-added-<id>` / `diff-mark-removed-<id>`
//!                                         for the other two marks)
//! - `diff-fact-rationale-<id>`            the clickable rationale fact row of a changed node
//! - `diff-text-pane`                      the centre text-diff viewer
//!
//! Conflict mode
//! - `conflict-mode`                      root of the conflict left pane
//! - `conflict-list`                      the conflict list body
//! - `conflict-row-<path>`                 one row per conflicted path
//! - `conflict-document`                  the centre workspace of the loaded conflict
//! - `conflict-side-<n>`                   side `n` of the document (0-based, document order)
//! - `conflict-take-side-<n>`              that side's take-side button
//! - `conflict-region-<n>`                 parsed conflict region `n`
//! - `conflict-region-<n>-side-<m>`        region `n`'s choice button for side `m`
//! - `conflict-apply-regions`              apply the chosen regions
//! - `conflict-mark-resolved`              stage/snapshot the manually edited file
//! - `conflict-notice`                    the resolution outcome notice
//!
//! All tests use scratch directories under the system temp dir and remove them
//! on drop (also on panic). `/deccy-new` is only ever read, never written.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

use serde_json::{json, Value};

const VIEWPORT: &str = "1440x900";

/// The one decision these temporary stores hold. 32 characters, so deccy
/// accepts it as a record id.
const NODE_ID: &str = "zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz";

static TEMP_COUNTER: AtomicUsize = AtomicUsize::new(0);

// ---------------------------------------------------------------------------
// Headless driver
// ---------------------------------------------------------------------------

/// A unique scratch directory removed when the test ends (also on panic).
struct Scratch {
    path: PathBuf,
}

impl Scratch {
    fn new(label: &str) -> Self {
        let n = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "deccy-gui-phase5-{label}-{}-{n}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create scratch directory");
        Self { path }
    }

    fn file(&self, name: &str) -> PathBuf {
        self.path.join(name)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn run(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_deccy-gui"))
        .args(args)
        .output()
        .expect("run deccy-gui binary")
}

/// Run the binary with `--tree` plus `args` and return the element tree JSON.
fn tree_with(scratch: &Scratch, name: &str, args: &[&str]) -> String {
    let tree = scratch.file(name);
    let mut argv = vec!["--tree", tree.to_str().unwrap()];
    argv.extend_from_slice(args);
    let out = run(&argv);
    assert!(
        out.status.success(),
        "deccy-gui --tree exited with {:?}\nstderr:\n{}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );
    let text = fs::read_to_string(&tree).expect("read the written element tree");
    assert!(
        text.contains("\"elements\""),
        "element tree has no elements array: {text}"
    );
    text
}

fn tree_for(scratch: &Scratch, name: &str, store: &Path) -> String {
    tree_with(
        scratch,
        name,
        &["--size", VIEWPORT, store.to_str().unwrap()],
    )
}

/// Write `script` and render the tree after replaying it headlessly.
fn script_tree(scratch: &Scratch, name: &str, script: Value, store: &Path) -> String {
    let path = scratch.file(&format!("{name}.script.json"));
    fs::write(&path, script.to_string()).expect("write the input script");
    tree_with(
        scratch,
        &format!("{name}.tree.json"),
        &[
            "--script",
            path.to_str().unwrap(),
            "--size",
            VIEWPORT,
            store.to_str().unwrap(),
        ],
    )
}

// ---------------------------------------------------------------------------
// Tree helpers
// ---------------------------------------------------------------------------

fn elements(tree: &str) -> Vec<Value> {
    let value: Value = serde_json::from_str(tree).expect("the tree is JSON");
    value["elements"]
        .as_array()
        .expect("the tree has an elements array")
        .clone()
}

fn element_key(element: &Value) -> Option<&str> {
    element.get("key").and_then(Value::as_str)
}

fn has_key(tree: &str, key: &str) -> bool {
    elements(tree)
        .iter()
        .any(|element| element_key(element) == Some(key))
}

fn assert_key(tree: &str, key: &str) {
    assert!(
        has_key(tree, key),
        "expected a keyed element {key:?}\n(Phase 5 must render it with `el().key({key:?})`)\n\
         tree (truncated):\n{}",
        truncate(tree, 5000)
    );
}

fn assert_no_key(tree: &str, key: &str) {
    assert!(
        !has_key(tree, key),
        "did not expect a keyed element {key:?}\ntree (truncated):\n{}",
        truncate(tree, 5000)
    );
}

fn texts(tree: &str) -> Vec<String> {
    elements(tree)
        .iter()
        .filter(|element| element.get("role").and_then(Value::as_str) == Some("text"))
        .filter_map(|element| element.get("text").and_then(Value::as_str))
        .map(str::to_string)
        .collect()
}

/// Loose, case-insensitive substring check over the raw tree JSON.
fn assert_mentions(tree: &str, needle: &str) {
    let haystack = tree.to_lowercase();
    let needle_lower = needle.to_lowercase();
    assert!(
        haystack.contains(&needle_lower),
        "expected the element tree to mention {needle:?}\ntree (truncated):\n{}",
        truncate(tree, 5000)
    );
}

fn truncate(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_string();
    }
    let half = max / 2;
    let head: String = text.chars().take(half).collect();
    let tail: String = text
        .chars()
        .rev()
        .take(half)
        .collect::<String>()
        .chars()
        .rev()
        .collect();
    format!("{head}\n…[truncated]…\n{tail}")
}

// ---------------------------------------------------------------------------
// Temporary deccy stores
// ---------------------------------------------------------------------------

fn write_file(root: &Path, relative: &str, content: &[u8]) {
    let full = root.join(relative);
    if let Some(parent) = full.parent() {
        fs::create_dir_all(parent).expect("create parent directory");
    }
    fs::write(&full, content).expect("write fixture file");
}

/// Write a minimal, valid deccy store with one decision.
///
/// `rationale` is the prose content (the record points at
/// `rationale/<id>.md`); `claim` is one claimed repository-relative path.
fn write_store(root: &Path, title: &str, rationale: Option<&str>, claim: Option<&str>) {
    let deccy = root.join(".deccy");
    fs::create_dir_all(deccy.join("nodes")).expect("create nodes directory");
    fs::create_dir_all(deccy.join("rationale")).expect("create rationale directory");

    let claims = match claim {
        Some(path) => format!("{{\"{path}\":\"{}\"}}", "0".repeat(64)),
        None => "{}".to_string(),
    };
    let rationale_pointer = if rationale.is_some() {
        format!("\"rationale/{NODE_ID}.md\"")
    } else {
        "null".to_string()
    };
    let record = format!(
        "{{\"claims\":{claims},\"id\":\"{NODE_ID}\",\"kind\":\"decision\",\
         \"rationale\":{rationale_pointer},\"title\":\"{title}\",\"type\":\"text\"}}\n"
    );
    fs::write(deccy.join("nodes").join(format!("{NODE_ID}.json")), record)
        .expect("write node record");
    if let Some(content) = rationale {
        fs::write(
            deccy.join("rationale").join(format!("{NODE_ID}.md")),
            content,
        )
        .expect("write rationale");
    }
}

fn rationale_path() -> String {
    format!(".deccy/rationale/{NODE_ID}.md")
}

// ---------------------------------------------------------------------------
// Git helpers (real repositories, never jj)
// ---------------------------------------------------------------------------

fn git_output(root: &Path, args: &[&str]) -> Output {
    Command::new("git")
        .current_dir(root)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .args([
            "-c",
            "user.email=tests@deccy.invalid",
            "-c",
            "user.name=deccy gui tests",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .output()
        .unwrap_or_else(|error| panic!("run git {args:?}: {error}"))
}

fn git(root: &Path, args: &[&str]) -> String {
    let out = git_output(root, args);
    assert!(
        out.status.success(),
        "git {args:?} failed:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn git_may_fail(root: &Path, args: &[&str]) -> bool {
    git_output(root, args).status.success()
}

fn git_init(root: &Path) {
    git(root, &["-c", "init.defaultBranch=main", "init", "-q", "."]);
}

fn git_commit(root: &Path, message: &str) {
    git(root, &["add", "-A"]);
    git(root, &["commit", "-qm", message]);
}

fn rev(root: &Path, revision: &str) -> String {
    git(root, &["rev-parse", revision]).trim().to_string()
}

fn short(revision: &str) -> String {
    revision.chars().take(8).collect()
}

fn unmerged(root: &Path, path: &str) -> String {
    git(root, &["ls-files", "-u", "--", path])
}

/// A store committed to git with two extra commits, so `HEAD` has a parent.
/// Returns `(store, first_commit, second_commit)`.
fn git_history_store(scratch: &Scratch, label: &str) -> (PathBuf, String, String) {
    let store = scratch.file(label);
    write_store(&store, "history decision", Some("alpha\nbeta\n"), None);
    git_init(&store);
    git_commit(&store, "base store");
    let first = rev(&store, "HEAD");

    write_file(&store, &rationale_path(), b"alpha\nbeta\ngamma\n");
    git_commit(&store, "second: rationale");
    let second = rev(&store, "HEAD");
    (store, first, second)
}

/// A real git merge conflict on `path`, inside a store whose one node claims
/// that path. The conflicted file has base/ours/theirs sides.
fn git_conflict_fixture(scratch: &Scratch, label: &str, path: &str) -> PathBuf {
    let store = scratch.file(label);
    write_store(&store, "conflicted decision", None, Some(path));
    git_init(&store);
    write_file(&store, path, b"base\n");
    git_commit(&store, "base");

    git(&store, &["checkout", "-q", "-b", "side"]);
    write_file(&store, path, b"theirs\n");
    git_commit(&store, "theirs");

    git(&store, &["checkout", "-q", "main"]);
    write_file(&store, path, b"ours\n");
    git_commit(&store, "ours");

    assert!(
        !git_may_fail(&store, &["merge", "side"]),
        "the fixture merge must conflict"
    );
    assert!(
        !unmerged(&store, path).trim().is_empty(),
        "git must report the path as unmerged after the conflicting merge"
    );
    store
}

// ---------------------------------------------------------------------------
// 1. Entering and leaving the modes
// ---------------------------------------------------------------------------

#[test]
fn diff_mode_toggles_with_d_and_shows_its_pane() {
    let scratch = Scratch::new("diff-toggle");
    let store = scratch.file("store");
    write_store(&store, "toggle decision", Some("alpha\n"), None);

    let base = tree_for(&scratch, "base.json", &store);
    assert_no_key(&base, "diff-mode");
    assert_no_key(&base, "conflict-mode");

    let opened = script_tree(
        &scratch,
        "opened",
        json!([
            {"t": 0.1, "type": "key", "name": "d"},
            {"t": 0.3, "type": "mark", "name": "end"}
        ]),
        &store,
    );
    assert_key(&opened, "diff-mode");
    assert_key(&opened, "diff-side-from");
    assert_key(&opened, "diff-side-to");
    // No VCS: only the working-tree row exists, with a muted note.
    assert_key(&opened, "diff-history-working-tree");
    assert_mentions(&opened, "no revisions");

    let closed = script_tree(
        &scratch,
        "closed",
        json!([
            {"t": 0.1, "type": "key", "name": "d"},
            {"t": 0.2, "type": "tap", "key": "diff-side-from", "wait_s": 1},
            {"t": 0.3, "type": "key", "name": "d"},
            {"t": 0.4, "type": "mark", "name": "end"}
        ]),
        &store,
    );
    assert_no_key(&closed, "diff-mode");
}

#[test]
fn diff_and_conflict_modes_are_mutually_exclusive() {
    let scratch = Scratch::new("exclusive");
    let store = scratch.file("store");
    write_store(&store, "exclusive decision", None, None);

    let after_d = script_tree(
        &scratch,
        "after-d",
        json!([
            {"t": 0.1, "type": "key", "name": "c"},
            {"t": 0.2, "type": "tap", "key": "conflict-mode", "wait_s": 1},
            {"t": 0.3, "type": "key", "name": "d"},
            {"t": 0.4, "type": "mark", "name": "end"}
        ]),
        &store,
    );
    assert_key(&after_d, "diff-mode");
    assert_no_key(&after_d, "conflict-mode");

    let after_c = script_tree(
        &scratch,
        "after-c",
        json!([
            {"t": 0.1, "type": "key", "name": "d"},
            {"t": 0.2, "type": "tap", "key": "diff-mode", "wait_s": 1},
            {"t": 0.3, "type": "key", "name": "c"},
            {"t": 0.4, "type": "mark", "name": "end"}
        ]),
        &store,
    );
    assert_key(&after_c, "conflict-mode");
    assert_no_key(&after_c, "diff-mode");
}

#[test]
fn missing_vcs_states_explain_themselves() {
    let scratch = Scratch::new("no-vcs");
    let store = scratch.file("store");
    write_store(&store, "no vcs decision", None, None);

    let diff = script_tree(
        &scratch,
        "diff",
        json!([
            {"t": 0.1, "type": "key", "name": "d"},
            {"t": 0.3, "type": "mark", "name": "end"}
        ]),
        &store,
    );
    assert_key(&diff, "diff-mode");
    assert_mentions(&diff, "no revisions");

    let conflicts = script_tree(
        &scratch,
        "conflicts",
        json!([
            {"t": 0.1, "type": "key", "name": "c"},
            {"t": 0.3, "type": "mark", "name": "end"}
        ]),
        &store,
    );
    assert_key(&conflicts, "conflict-mode");
    assert_mentions(&conflicts, "no repository");
}

// ---------------------------------------------------------------------------
// 2. History, sides and revisions
// ---------------------------------------------------------------------------

#[test]
fn diff_history_lists_recent_revisions_with_subjects() {
    let scratch = Scratch::new("history");
    let store = scratch.file("store");
    write_store(&store, "history decision", Some("one\n"), None);
    git_init(&store);
    git_commit(&store, "base store");
    let first = rev(&store, "HEAD");
    write_file(&store, &rationale_path(), b"two\n");
    git_commit(&store, "second: rationale");
    let second = rev(&store, "HEAD");
    write_file(&store, "notes.txt", b"notes\n");
    git_commit(&store, "third: notes");
    let third = rev(&store, "HEAD");

    let tree = script_tree(
        &scratch,
        "history",
        json!([
            {"t": 0.1, "type": "key", "name": "d"},
            {"t": 0.2, "type": "tap", "key": format!("diff-history-row-{}", short(&first)), "wait_s": 3},
            {"t": 0.3, "type": "mark", "name": "end"}
        ]),
        &store,
    );

    assert_key(&tree, "diff-history-working-tree");
    for (revision, subject) in [
        (&first, "base store"),
        (&second, "second: rationale"),
        (&third, "third: notes"),
    ] {
        assert_key(&tree, &format!("diff-history-row-{}", short(revision)));
        assert_mentions(&tree, subject);
    }
}

#[test]
fn choosing_sides_recomputes_and_opens_the_matching_text_diff() {
    let scratch = Scratch::new("sides");
    let store = scratch.file("store");
    write_store(&store, "sides decision", Some("one\n"), None);
    git_init(&store);
    git_commit(&store, "first: one");
    let first = rev(&store, "HEAD");
    write_file(&store, &rationale_path(), b"two\n");
    git_commit(&store, "second: two");
    let second = rev(&store, "HEAD");
    write_file(&store, "notes.txt", b"notes\n");
    git_commit(&store, "third: notes");

    // HEAD's parent is the "two" commit and the working tree is also "two", so
    // the default comparison has no change: only choosing first -> second can
    // produce the changed mark and the text diff this test opens.
    let before = script_tree(
        &scratch,
        "sides-before",
        json!([
            {"t": 0.1, "type": "key", "name": "d"},
            {"t": 0.3, "type": "mark", "name": "end"}
        ]),
        &store,
    );
    assert_no_key(&before, &format!("diff-mark-changed-{NODE_ID}"));

    let tree = script_tree(
        &scratch,
        "sides",
        json!([
            {"t": 0.1, "type": "key", "name": "d"},
            {"t": 0.2, "type": "tap", "key": "diff-side-from", "wait_s": 1},
            {"t": 0.3, "type": "tap", "key": format!("diff-history-row-{}", short(&first)), "wait_s": 2},
            {"t": 0.4, "type": "tap", "key": "diff-side-to", "wait_s": 1},
            {"t": 0.5, "type": "tap", "key": format!("diff-history-row-{}", short(&second)), "wait_s": 2},
            {"t": 0.6, "type": "tap", "key": format!("diff-mark-changed-{NODE_ID}"), "wait_s": 3},
            {"t": 0.7, "type": "tap", "key": format!("card-{NODE_ID}"), "wait_s": 1},
            {"t": 0.8, "type": "tap", "key": format!("diff-fact-rationale-{NODE_ID}"), "wait_s": 3},
            {"t": 0.9, "type": "tap", "key": "diff-text-pane", "wait_s": 3},
            {"t": 1.0, "type": "mark", "name": "end"}
        ]),
        &store,
    );

    assert_key(&tree, "diff-text-pane");
    assert_mentions(&tree, "one");
    assert_mentions(&tree, "two");
}

// ---------------------------------------------------------------------------
// 3. Graph overlay and the centre text diff
// ---------------------------------------------------------------------------

#[test]
fn diff_overlay_marks_the_changed_card_and_the_text_pane_shows_changed_lines() {
    let scratch = Scratch::new("overlay");
    let store = scratch.file("store");
    write_store(&store, "overlay decision", Some("alpha\nbeta\n"), None);
    git_init(&store);
    git_commit(&store, "base store");
    write_file(&store, "notes.txt", b"notes\n");
    git_commit(&store, "notes");
    write_file(&store, &rationale_path(), b"alpha\nBETA CHANGED\ngamma\n");

    let tree = script_tree(
        &scratch,
        "overlay",
        json!([
            {"t": 0.1, "type": "key", "name": "d"},
            {"t": 0.2, "type": "tap", "key": format!("diff-mark-changed-{NODE_ID}"), "wait_s": 3},
            {"t": 0.3, "type": "tap", "key": format!("card-{NODE_ID}"), "wait_s": 1},
            {"t": 0.4, "type": "tap", "key": format!("diff-fact-rationale-{NODE_ID}"), "wait_s": 3},
            {"t": 0.5, "type": "tap", "key": "diff-text-pane", "wait_s": 3},
            {"t": 0.6, "type": "mark", "name": "end"}
        ]),
        &store,
    );

    assert_key(&tree, &format!("diff-mark-changed-{NODE_ID}"));
    assert_key(&tree, "diff-text-pane");
    assert_mentions(&tree, "BETA CHANGED");
    assert_mentions(&tree, "beta");
    assert_mentions(&tree, "gamma");
}

#[test]
fn an_oversized_text_side_is_refused_with_the_cap_in_the_viewer() {
    let scratch = Scratch::new("cap");
    let store = scratch.file("store");
    write_store(&store, "cap decision", Some("small\n"), None);
    git_init(&store);
    git_commit(&store, "base store");
    // Over the 1 MiB text-diff cap, still valid UTF-8 so the graph loads it.
    let huge = "x\n".repeat(600_000);
    write_file(&store, &rationale_path(), huge.as_bytes());

    let tree = script_tree(
        &scratch,
        "cap",
        json!([
            {"t": 0.1, "type": "key", "name": "d"},
            {"t": 0.2, "type": "tap", "key": format!("diff-mark-changed-{NODE_ID}"), "wait_s": 3},
            {"t": 0.3, "type": "tap", "key": format!("card-{NODE_ID}"), "wait_s": 1},
            {"t": 0.4, "type": "tap", "key": format!("diff-fact-rationale-{NODE_ID}"), "wait_s": 3},
            {"t": 0.5, "type": "tap", "key": "diff-text-pane", "wait_s": 3},
            {"t": 0.6, "type": "mark", "name": "end"}
        ]),
        &store,
    );

    assert_key(&tree, "diff-text-pane");
    assert_mentions(&tree, "ceiling");
    assert_mentions(&tree, "1048576");
}

// ---------------------------------------------------------------------------
// 4. Conflict mode
// ---------------------------------------------------------------------------

#[test]
fn conflict_list_groups_the_path_and_the_workspace_shows_native_sides() {
    let scratch = Scratch::new("conflict-doc");
    let store = git_conflict_fixture(&scratch, "store", "f.txt");

    let tree = script_tree(
        &scratch,
        "conflict-doc",
        json!([
            {"t": 0.1, "type": "key", "name": "c"},
            {"t": 0.2, "type": "tap", "key": "conflict-row-f.txt", "wait_s": 2},
            {"t": 0.3, "type": "tap", "key": "conflict-side-0", "wait_s": 2},
            {"t": 0.4, "type": "mark", "name": "end"}
        ]),
        &store,
    );

    assert_key(&tree, "conflict-mode");
    assert_key(&tree, "conflict-list");
    assert_mentions(&tree, "f.txt");
    assert_mentions(&tree, "claim");
    assert_mentions(&tree, "conflicts");
    assert_mentions(&tree, "git");

    assert_key(&tree, "conflict-document");
    assert_mentions(&tree, "stage 1 (base)");
    assert_mentions(&tree, "stage 2 (ours)");
    assert_mentions(&tree, "stage 3 (theirs)");
    assert_mentions(&tree, "<<<<<<<");
    assert_key(&tree, "conflict-region-0");
    assert_key(&tree, "conflict-take-side-0");
    assert_key(&tree, "conflict-mark-resolved");
}

#[test]
fn taking_a_side_writes_the_side_bytes_and_stages_the_path() {
    let scratch = Scratch::new("conflict-take");
    let store = git_conflict_fixture(&scratch, "store", "f.txt");

    let tree = script_tree(
        &scratch,
        "conflict-take",
        json!([
            {"t": 0.1, "type": "key", "name": "c"},
            {"t": 0.2, "type": "tap", "key": "conflict-row-f.txt", "wait_s": 2},
            {"t": 0.3, "type": "tap", "key": "conflict-take-side-0", "wait_s": 2},
            {"t": 0.4, "type": "tap", "key": "conflict-notice", "wait_s": 3},
            {"t": 0.5, "type": "mark", "name": "end"}
        ]),
        &store,
    );

    let working = fs::read(store.join("f.txt")).expect("read the resolved working file");
    assert_eq!(
        working, b"ours\n",
        "take side 0 (stage 2, ours) must write exactly that side's bytes"
    );
    assert!(
        unmerged(&store, "f.txt").trim().is_empty(),
        "the path must no longer be unmerged after taking a side:\n{}",
        unmerged(&store, "f.txt")
    );
    assert_mentions(&tree, "resolved");
}

#[test]
fn region_merge_applies_the_chosen_side() {
    let scratch = Scratch::new("conflict-regions");
    let store = git_conflict_fixture(&scratch, "store", "f.txt");

    let tree = script_tree(
        &scratch,
        "conflict-regions",
        json!([
            {"t": 0.1, "type": "key", "name": "c"},
            {"t": 0.2, "type": "tap", "key": "conflict-row-f.txt", "wait_s": 2},
            {"t": 0.3, "type": "tap", "key": "conflict-region-0-side-0", "wait_s": 2},
            {"t": 0.4, "type": "tap", "key": "conflict-apply-regions", "wait_s": 2},
            {"t": 0.5, "type": "tap", "key": "conflict-notice", "wait_s": 3},
            {"t": 0.6, "type": "mark", "name": "end"}
        ]),
        &store,
    );

    let working = fs::read(store.join("f.txt")).expect("read the merged working file");
    assert_eq!(
        working, b"ours\n",
        "choosing side 0 for the only region and applying must leave ours"
    );
    assert!(
        unmerged(&store, "f.txt").trim().is_empty(),
        "applying regions must stage the merged file:\n{}",
        unmerged(&store, "f.txt")
    );
    assert_mentions(&tree, "resolved");
}

#[test]
fn mark_resolved_stages_a_manually_edited_file_without_rewriting_it() {
    let scratch = Scratch::new("conflict-mark");
    let store = git_conflict_fixture(&scratch, "store", "f.txt");
    write_file(&store, "f.txt", b"manually fixed\n");

    let tree = script_tree(
        &scratch,
        "conflict-mark",
        json!([
            {"t": 0.1, "type": "key", "name": "c"},
            {"t": 0.2, "type": "tap", "key": "conflict-row-f.txt", "wait_s": 2},
            {"t": 0.3, "type": "tap", "key": "conflict-mark-resolved", "wait_s": 2},
            {"t": 0.4, "type": "tap", "key": "conflict-notice", "wait_s": 3},
            {"t": 0.5, "type": "mark", "name": "end"}
        ]),
        &store,
    );

    assert_eq!(
        fs::read(store.join("f.txt")).expect("read the working file"),
        b"manually fixed\n",
        "mark resolved must never rewrite the working file"
    );
    assert!(
        unmerged(&store, "f.txt").trim().is_empty(),
        "mark resolved must stage the manual edit:\n{}",
        unmerged(&store, "f.txt")
    );
    assert_mentions(&tree, "resolved");
}

// ---------------------------------------------------------------------------
// 5. Review additions: working-tree preview and the read-only guarantee
// ---------------------------------------------------------------------------

/// Clicking the pinned working-tree row with no marker armed previews the
/// working tree against `HEAD` (the change it sits on top of), not against
/// `HEAD`'s parent. The fixture's working tree equals `HEAD`, so a correct
/// preview reports no changed node at all.
#[test]
fn clicking_the_working_tree_row_previews_against_head_not_its_parent() {
    let scratch = Scratch::new("working-tree-preview");
    let (store, _first, _second) = git_history_store(&scratch, "store");

    let tree = script_tree(
        &scratch,
        "working-tree-preview",
        json!([
            {"t": 0.1, "type": "key", "name": "d"},
            {"t": 0.2, "type": "tap", "key": "diff-history-working-tree", "wait_s": 2},
            {"t": 0.3, "type": "mark", "name": "end"}
        ]),
        &store,
    );

    assert_no_key(&tree, &format!("diff-mark-changed-{NODE_ID}"));
}

/// Entering diff mode, opening a fact text diff and closing it again reads the
/// repository only: the working tree and `HEAD` are exactly as they were.
#[test]
fn diff_inspection_never_writes_to_the_repository() {
    let scratch = Scratch::new("diff-read-only");
    let (store, _first, _second) = git_history_store(&scratch, "store");
    let head_before = rev(&store, "HEAD");
    assert_eq!(git(&store, &["status", "--porcelain"]), "");

    let tree = script_tree(
        &scratch,
        "diff-read-only",
        json!([
            {"t": 0.1, "type": "key", "name": "d"},
            {"t": 0.2, "type": "tap", "key": format!("diff-mark-changed-{NODE_ID}"), "wait_s": 2},
            {"t": 0.3, "type": "tap", "key": format!("card-{NODE_ID}"), "wait_s": 1},
            {"t": 0.4, "type": "tap", "key": format!("diff-fact-rationale-{NODE_ID}"), "wait_s": 2},
            {"t": 0.5, "type": "mark", "name": "end"}
        ]),
        &store,
    );

    assert_key(&tree, "diff-text-pane");
    assert_eq!(rev(&store, "HEAD"), head_before, "HEAD must not move");
    assert_eq!(
        git(&store, &["status", "--porcelain"]),
        "",
        "diff mode must leave the working tree untouched"
    );
}

/// A revision basis withholds the working-tree-only CLI actions from the
/// actions menu without adding a description row.
#[test]
fn a_revision_basis_withholds_the_working_tree_actions() {
    let scratch = Scratch::new("revision-actions");
    let (store, _first, second) = git_history_store(&scratch, "store");

    let tree = script_tree(
        &scratch,
        "revision-actions",
        json!([
            {"t": 0.1, "type": "key", "name": "d"},
            {"t": 0.2, "type": "tap", "key": "diff-side-to", "wait_s": 1},
            {"t": 0.3, "type": "tap", "key": format!("diff-history-row-{}", short(&second)), "wait_s": 2},
            {"t": 0.4, "type": "tap", "key": "actions-button", "wait_s": 1},
            {"t": 0.5, "type": "mark", "name": "end"}
        ]),
        &store,
    );

    assert_no_key(&tree, "action-validate");
    assert_no_key(&tree, "actions-revision-note");
    assert!(
        !tree.to_lowercase().contains("this diff shows a revision"),
        "the actions menu must not carry a revision description\n{}",
        truncate(&tree, 3000)
    );
}
