//! Stage 3 (red) tests: conflict mode UI — viewing conflicts only.
//!
//! Pins the conflict-mode contract green must implement: `conflict_view`
//! state/helpers, `AppView::toggle_conflicts` / `select_conflict` /
//! `close_conflict_workspace` / `open_conflict_editor` /
//! `reconcile_conflicts_after_load`, the `c` intent, Escape priority,
//! toolbar/actions/left-pane/workspace wiring, and reload reconciliation.
//! Real temporary git (and jj) conflicted repositories throughout.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

use deccy::vcs::Backend;
use gpui::Modifiers;

use crate::conflict_view::{self, ConflictView};
use crate::conflicts::{ConflictRole, ConflictRow, ConflictState};
use crate::model::Model;
use crate::view::{intent, AppView, Intent};

static NEXT_DIR: AtomicUsize = AtomicUsize::new(0);

fn unique_root(name: &str) -> PathBuf {
    let unique = format!(
        "deccy-gui-conflict-ui-{name}-{}-{}",
        std::process::id(),
        NEXT_DIR.fetch_add(1, Ordering::Relaxed)
    );
    let root = env::temp_dir().join(unique);
    if root.exists() {
        fs::remove_dir_all(&root).expect("remove stale temp dir");
    }
    fs::create_dir_all(&root).expect("create temp dir");
    root
}

// ---------------------------------------------------------------------------
// Pure helpers: default state, count/rows, role labels, intents.

fn row(path: &str, role: ConflictRole) -> ConflictRow {
    ConflictRow {
        path: path.to_string(),
        role,
        side_count: None,
    }
}

fn model_with(state: ConflictState, backend: Backend) -> Model {
    Model {
        root: PathBuf::from("/tmp/deccy-conflict-ui-fixture"),
        vcs: backend,
        nodes: Default::default(),
        order: Vec::new(),
        edges: Vec::new(),
        ghosts: Default::default(),
        findings: Vec::new(),
        counts: Default::default(),
        conflicts: state,
    }
}

fn ready_model() -> Model {
    model_with(
        ConflictState::Ready(vec![
            row(
                ".deccy/nodes/abc.json",
                ConflictRole::Record {
                    id: "abc".to_string(),
                },
            ),
            row(
                "src.txt",
                ConflictRole::Claim {
                    owners: vec!["abc".to_string()],
                    path: "src.txt".to_string(),
                },
            ),
        ]),
        Backend::Git,
    )
}

#[test]
fn conflict_view_default_is_closed_and_empty() {
    let view = ConflictView::default();
    assert!(!view.open, "conflict view must start closed");
    assert_eq!(view.selected, None);
    assert_eq!(view.document, None);
    assert_eq!(view.error, None);
    assert_eq!(view.notice, None);
}

#[test]
fn conflict_view_count_and_rows_follow_model_state() {
    let ready = ready_model();
    assert_eq!(conflict_view::count(&ready), 2, "Ready rows count");
    assert_eq!(
        conflict_view::rows(&ready),
        ready_model().conflicts_rows_for_test(),
        "rows must be the Ready rows verbatim"
    );

    for (label, state) in [
        ("clean", ConflictState::Clean),
        ("no-vcs", ConflictState::NoVcs),
        (
            "refused",
            ConflictState::Refused(deccy::refusal::Refusal::new("nope")),
        ),
    ] {
        let model = model_with(state, Backend::None);
        assert_eq!(conflict_view::count(&model), 0, "{label} count must be 0");
        assert!(
            conflict_view::rows(&model).is_empty(),
            "{label} rows must be empty"
        );
    }
}

// The pure rows assertion above needs the Ready rows without going through
// the helper under test a second time.
trait RowsForTest {
    fn conflicts_rows_for_test(&self) -> &[ConflictRow];
}
impl RowsForTest for Model {
    fn conflicts_rows_for_test(&self) -> &[ConflictRow] {
        match &self.conflicts {
            ConflictState::Ready(rows) => rows,
            _ => &[],
        }
    }
}

#[test]
fn conflict_view_role_labels() {
    assert_eq!(
        conflict_view::role_label(&ConflictRole::Record {
            id: "abc".to_string()
        }),
        "record"
    );
    assert_eq!(
        conflict_view::role_label(&ConflictRole::Rationale {
            node: "abc".to_string(),
            path: "r.md".to_string()
        }),
        "rationale"
    );
    assert_eq!(
        conflict_view::role_label(&ConflictRole::Claim {
            owners: vec!["abc".to_string()],
            path: "src.txt".to_string()
        }),
        "claim"
    );
    assert_eq!(conflict_view::role_label(&ConflictRole::Other), "other");
}

fn mods(platform: bool, control: bool, alt: bool, shift: bool) -> Modifiers {
    Modifiers {
        control,
        alt,
        shift,
        platform,
        function: false,
    }
}

#[test]
fn c_intent_plain_toggles_cmd_copies_and_modifiers_search_stay_none() {
    let plain = mods(false, false, false, false);
    let platform = mods(true, false, false, false);
    let control = mods(false, true, false, false);
    let alt = mods(false, false, true, false);

    assert_eq!(
        intent(&plain, "c", false),
        Some(Intent::ToggleConflicts),
        "plain c in normal mode must toggle conflicts"
    );
    assert_eq!(
        intent(&plain, "c", true),
        None,
        "c in search mode stays with the search field"
    );
    for search_active in [false, true] {
        assert_eq!(
            intent(&platform, "c", search_active),
            Some(Intent::Copy),
            "cmd-c must still copy (search_active={search_active})"
        );
        assert_eq!(
            intent(&control, "c", search_active),
            None,
            "ctrl-c is not the conflicts intent"
        );
        assert_eq!(
            intent(&alt, "c", search_active),
            None,
            "alt-c is not the conflicts intent"
        );
    }
}

// ---------------------------------------------------------------------------
// Real git/jj conflicted fixtures with a minimal deccy store.

struct Fixture {
    root: PathBuf,
    node: String,
}

impl Fixture {
    fn path(&self) -> &Path {
        &self.root
    }
    fn write(&self, relative: &str, text: &str) {
        let full = self.root.join(relative);
        if let Some(parent) = full.parent() {
            fs::create_dir_all(parent).expect("create parent dir");
        }
        fs::write(&full, text).expect("write fixture file");
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn git_available() -> bool {
    Command::new("git")
        .arg("--version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}
fn jj_available() -> bool {
    Command::new("jj")
        .arg("--version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

fn git_output(root: &Path, args: &[&str]) -> std::process::Output {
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
        .unwrap_or_else(|e| panic!("run git {args:?}: {e}"))
}
fn git(root: &Path, args: &[&str]) -> String {
    let out = git_output(root, args);
    assert!(
        out.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).to_string()
}

/// Minimal store: one decision node, so node selection has something to hold.
fn write_store(root: &Path) -> String {
    fs::create_dir_all(root.join(".deccy/nodes")).expect("nodes dir");
    fs::create_dir_all(root.join(".deccy/rationale")).expect("rationale dir");
    let node = "z".repeat(32);
    fs::write(
        root.join(".deccy/nodes").join(format!("{node}.json")),
        format!(
            "{{\"claims\":{{}},\"id\":\"{node}\",\"kind\":\"decision\",\"rationale\":null,\"title\":\"A decision\",\"type\":\"text\"}}\n"
        ),
    )
    .expect("write node record");
    node
}

fn write_at(root: &Path, relative: &str, text: &str) {
    let full = root.join(relative);
    if let Some(parent) = full.parent() {
        fs::create_dir_all(parent).expect("create parent dir");
    }
    fs::write(&full, text).expect("write fixture file");
}

/// Real git merge conflict on every `(path, base, ours, theirs)` file.
fn make_git_fixture(name: &str, files: &[(&str, &str, &str, &str)]) -> Fixture {
    let root = unique_root(name);
    git(&root, &["init", "--initial-branch=main", "."]);
    for (path, base, _, _) in files {
        write_at(&root, path, base);
    }
    git(&root, &["add", "-A"]);
    git(&root, &["commit", "-m", "base"]);
    git(&root, &["checkout", "-b", "side"]);
    for (path, _, _, theirs) in files {
        write_at(&root, path, theirs);
    }
    git(&root, &["add", "-A"]);
    git(&root, &["commit", "-m", "side"]);
    git(&root, &["checkout", "main"]);
    for (path, _, ours, _) in files {
        write_at(&root, path, ours);
    }
    git(&root, &["add", "-A"]);
    git(&root, &["commit", "-m", "main"]);
    let merged = git_output(&root, &["merge", "side"]);
    assert!(
        !merged.status.success(),
        "fixture merge must conflict: {}",
        String::from_utf8_lossy(&merged.stdout)
    );
    let node = write_store(&root);
    Fixture { root, node }
}

fn jj_output(root: &Path, args: &[&str]) -> std::process::Output {
    Command::new("jj")
        .current_dir(root)
        .env("JJ_USER", "deccy gui tests")
        .env("JJ_EMAIL", "tests@deccy.invalid")
        .args(args)
        .output()
        .unwrap_or_else(|e| panic!("run jj {args:?}: {e}"))
}
fn jj(root: &Path, args: &[&str]) -> String {
    let out = jj_output(root, args);
    assert!(
        out.status.success(),
        "jj {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).to_string()
}

/// Real 2-sided jj conflict on f.txt (A vs B over base).
fn make_jj_fixture(name: &str) -> Fixture {
    let root = unique_root(name);
    jj(&root, &["git", "init", "."]);
    write_at(&root, "f.txt", "base\n");
    jj(&root, &["describe", "-m", "base"]);
    jj(&root, &["new", "-m", "A"]);
    write_at(&root, "f.txt", "A\n");
    jj(&root, &["bookmark", "create", "side-a", "-r", "@"]);
    jj(&root, &["new", "@-", "-m", "B"]);
    write_at(&root, "f.txt", "B\n");
    jj(&root, &["bookmark", "create", "side-b", "-r", "@"]);
    jj(&root, &["new", "side-a", "side-b", "-m", "merge"]);
    let listed = jj_output(
        &root,
        &["resolve", "--list", "-r", "@", "--ignore-working-copy"],
    );
    assert!(
        String::from_utf8_lossy(&listed.stdout).contains("-sided conflict"),
        "jj fixture must be conflicted"
    );
    let node = write_store(&root);
    Fixture { root, node }
}

// ---------------------------------------------------------------------------
// Headless window plumbing (mirrors the stage-2 patterns in view tests).

fn init(cx: &mut gpui::TestAppContext) {
    cx.update(|cx| {
        gpui::init(cx);
        crate::theme::install(cx);
    });
}

fn conflict_window<'a>(
    cx: &'a mut gpui::TestAppContext,
    root: PathBuf,
) -> (gpui::Entity<AppView>, &'a mut gpui::VisualTestContext) {
    use gpui::AppContext as _;
    use std::cell::RefCell;
    use std::rc::Rc;
    let captured = Rc::new(RefCell::new(None));
    let capture = captured.clone();
    let (_, vcx) = cx.add_window_view(move |window, cx| {
        let view = cx.new(|cx| AppView::new(root, None, window, cx));
        *capture.borrow_mut() = Some(view.clone());
        gpui::component::Root::new(view, window, cx)
    });
    let view = captured.borrow().clone().expect("capture AppView");
    (view, vcx)
}

fn draw(cx: &mut gpui::VisualTestContext) {
    for _ in 0..2 {
        cx.update(|window, cx| window.draw(cx).clear(cx));
    }
}

fn press(cx: &mut gpui::VisualTestContext, key: &str) {
    use gpui::test::TestWindowExt as _;
    cx.update(|window, cx| window.press(key, cx));
}

fn rendered_paths(cx: &mut gpui::VisualTestContext) -> Vec<String> {
    use gpui::test::TestQueryExt as _;
    cx.update(|window, _| {
        window
            .elements()
            .iter()
            .map(|element| format!("{:?}", element.path()))
            .collect()
    })
}

fn two_file_git_fixture(name: &str) -> Fixture {
    make_git_fixture(
        name,
        &[
            ("f.txt", "base-f\n", "main-f\n", "side-f\n"),
            ("g.txt", "base-g\n", "main-g\n", "side-g\n"),
        ],
    )
}

#[gpui::test]
fn toggle_conflicts_opens_closes_and_preserves_node_selection(
    cx: &mut gpui::TestAppContext,
) {
    if !git_available() {
        println!("skip: git");
        return;
    }
    init(cx);
    let fixture = two_file_git_fixture("toggle");
    let node = fixture.node.clone();
    let (view, mut cx) = conflict_window(cx, fixture.root.clone());
    draw(&mut cx);

    view.read_with(cx, |view: &AppView, _| {
        assert!(view.model.is_some(), "fixture must load");
        assert!(
            matches!(view.model.as_ref().unwrap().conflicts, ConflictState::Ready(_)),
            "fixture must list conflicts: {:?}",
            view.model.as_ref().unwrap().conflicts
        );
        assert!(!view.conflict_view.open, "conflict mode starts closed");
    });

    view.update(cx, |view, cx| {
        view.select(node.clone(), cx);
        view.toggle_conflicts(cx);
    });
    view.read_with(cx, |view: &AppView, _| {
        assert!(view.conflict_view.open, "toggle_conflicts must open conflict mode");
        assert_eq!(
            view.selected.as_deref(),
            Some(node.as_str()),
            "opening conflicts must not clear the node selection"
        );
    });

    // Closing clears the whole conflict view state.
    view.update(cx, |view, cx| {
        view.conflict_view.selected = Some("f.txt".to_string());
        view.conflict_view.error = Some("boom".to_string());
        view.conflict_view.notice = Some("hi".to_string());
        view.toggle_conflicts(cx);
    });
    view.read_with(cx, |view: &AppView, _| {
        assert!(!view.conflict_view.open, "second toggle must close conflict mode");
        assert_eq!(view.conflict_view.selected, None, "close clears selected");
        assert_eq!(view.conflict_view.document, None, "close clears document");
        assert_eq!(view.conflict_view.error, None, "close clears error");
        assert_eq!(view.conflict_view.notice, None, "close clears notice");
        assert_eq!(
            view.selected.as_deref(),
            Some(node.as_str()),
            "closing conflicts must not clear the node selection"
        );
    });
}

#[gpui::test]
fn conflict_and_diff_modes_are_mutually_exclusive_both_directions(
    cx: &mut gpui::TestAppContext,
) {
    if !git_available() {
        println!("skip: git");
        return;
    }
    init(cx);
    let fixture = two_file_git_fixture("mutex");
    let node = fixture.node.clone();
    let (view, mut cx) = conflict_window(cx, fixture.root.clone());
    draw(&mut cx);

    // Conflicts open -> entering diff closes conflicts.
    view.update(cx, |view, cx| {
        view.select(node.clone(), cx);
        view.toggle_conflicts(cx);
    });
    view.update(cx, |view, cx| view.toggle_diff(cx));
    view.read_with(cx, |view: &AppView, _| {
        assert!(view.diff.is_some(), "toggle_diff must enter diff mode");
        assert!(
            !view.conflict_view.open,
            "entering diff must close conflict mode"
        );
    });

    // Diff open -> entering conflicts closes diff (via close_diff).
    view.update(cx, |view, cx| view.toggle_conflicts(cx));
    view.read_with(cx, |view: &AppView, _| {
        assert!(view.conflict_view.open, "toggle_conflicts must open conflict mode");
        assert!(view.diff.is_none(), "entering conflicts must leave diff mode");
    });

    // Leaving diff must not reopen conflicts.
    view.update(cx, |view, cx| view.toggle_diff(cx));
    view.update(cx, |view, cx| view.close_diff(cx));
    view.read_with(cx, |view: &AppView, _| {
        assert!(view.diff.is_none(), "close_diff must leave diff mode");
        assert!(
            !view.conflict_view.open,
            "leaving diff must not reopen conflicts"
        );
    });
}

#[gpui::test]
fn select_conflict_loads_git_document_replaces_and_bad_path_errors(
    cx: &mut gpui::TestAppContext,
) {
    if !git_available() {
        println!("skip: git");
        return;
    }
    init(cx);
    let fixture = two_file_git_fixture("select");
    let (view, mut cx) = conflict_window(cx, fixture.root.clone());
    draw(&mut cx);

    view.update(cx, |view, cx| {
        view.toggle_conflicts(cx);
        view.select_conflict("f.txt", cx);
    });
    view.read_with(cx, |view: &AppView, _| {
        assert_eq!(view.conflict_view.selected.as_deref(), Some("f.txt"));
        assert_eq!(view.conflict_view.error, None, "good select clears error");
        let doc = view
            .conflict_view
            .document
            .as_ref()
            .expect("selecting a real git conflict must load its document immediately");
        assert_eq!(doc.path, "f.txt");
        assert_eq!(doc.backend, Backend::Git);
        assert_eq!(doc.kind, crate::conflicts::ConflictContentKind::Text);
        assert_eq!(doc.sides.len(), 2, "git sides: {:?}", doc.sides);
        assert_eq!(doc.sides[0].label, "stage 2 (ours)");
        assert_eq!(doc.sides[1].label, "stage 3 (theirs)");
        assert!(
            matches!(
                doc.sides[0].state,
                crate::conflicts::SideState::Present(ref bytes) if bytes == b"main-f\n"
            ),
            "ours side bytes: {:?}",
            doc.sides[0]
        );
        assert!(
            matches!(
                doc.sides[1].state,
                crate::conflicts::SideState::Present(ref bytes) if bytes == b"side-f\n"
            ),
            "theirs side bytes: {:?}",
            doc.sides[1]
        );
        let base = doc.base.as_ref().expect("stage 1 base");
        assert_eq!(base.label, "stage 1 (base)");
        let raw = doc.raw.as_deref().expect("raw worktree text");
        assert!(raw.contains("<<<<<<<"), "raw carries markers: {raw:?}");
        assert!(raw.contains("main-f") && raw.contains("side-f"), "raw: {raw:?}");
    });

    // Selecting another path replaces the document.
    view.update(cx, |view, cx| view.select_conflict("g.txt", cx));
    view.read_with(cx, |view: &AppView, _| {
        assert_eq!(view.conflict_view.selected.as_deref(), Some("g.txt"));
        let doc = view
            .conflict_view
            .document
            .as_ref()
            .expect("second select must load g.txt");
        assert_eq!(doc.path, "g.txt");
        assert!(
            doc.raw.as_deref().is_some_and(|raw| raw.contains("main-g")),
            "replacement document raw: {:?}",
            doc.raw
        );
    });

    // A bad (escaping) path stores an error and drops the document.
    view.update(cx, |view, cx| view.select_conflict("../outside.txt", cx));
    view.read_with(cx, |view: &AppView, _| {
        assert_eq!(view.conflict_view.selected.as_deref(), Some("../outside.txt"));
        assert_eq!(view.conflict_view.document, None, "bad path must clear the document");
        let error = view
            .conflict_view
            .error
            .as_deref()
            .expect("bad path must store an error string");
        assert!(!error.is_empty(), "error must not be empty");
    });
}

#[gpui::test]
fn select_conflict_loads_jj_document(cx: &mut gpui::TestAppContext) {
    if !jj_available() {
        println!("skip: jj");
        return;
    }
    init(cx);
    let fixture = make_jj_fixture("jj-select");
    let (view, mut cx) = conflict_window(cx, fixture.root.clone());
    draw(&mut cx);

    view.update(cx, |view, cx| {
        view.toggle_conflicts(cx);
        view.select_conflict("f.txt", cx);
    });
    view.read_with(cx, |view: &AppView, _| {
        let doc = view
            .conflict_view
            .document
            .as_ref()
            .expect("selecting a real jj conflict must load its document");
        assert_eq!(doc.backend, Backend::Jj);
        assert_eq!(doc.sides.len(), 2, "jj sides: {:?}", doc.sides);
        assert!(
            doc.raw.as_deref().is_some_and(|raw| raw.contains("<<<<<<< conflict")),
            "jj raw materialisation: {:?}",
            doc.raw
        );
    });
}

#[gpui::test]
fn close_conflict_workspace_clears_selection_but_keeps_mode_open(
    cx: &mut gpui::TestAppContext,
) {
    if !git_available() {
        println!("skip: git");
        return;
    }
    init(cx);
    let fixture = two_file_git_fixture("close-ws");
    let node = fixture.node.clone();
    let (view, mut cx) = conflict_window(cx, fixture.root.clone());
    draw(&mut cx);

    view.update(cx, |view, cx| {
        view.select(node.clone(), cx);
        view.toggle_conflicts(cx);
        view.select_conflict("f.txt", cx);
        view.close_conflict_workspace(cx);
    });
    view.read_with(cx, |view: &AppView, _| {
        assert!(view.conflict_view.open, "closing the workspace keeps conflict mode open");
        assert_eq!(view.conflict_view.selected, None);
        assert_eq!(view.conflict_view.document, None);
        assert_eq!(view.conflict_view.error, None);
        assert_eq!(view.conflict_view.notice, None);
        assert_eq!(
            view.selected.as_deref(),
            Some(node.as_str()),
            "closing the workspace must not clear the node selection"
        );
    });
}

#[gpui::test]
fn escape_closes_conflict_workspace_before_clearing_node_selection(
    cx: &mut gpui::TestAppContext,
) {
    if !git_available() {
        println!("skip: git");
        return;
    }
    init(cx);
    let fixture = two_file_git_fixture("escape");
    let node = fixture.node.clone();
    let (view, mut cx) = conflict_window(cx, fixture.root.clone());
    draw(&mut cx);

    view.update(cx, |view, cx| {
        view.select(node.clone(), cx);
        view.toggle_conflicts(cx);
        view.select_conflict("f.txt", cx);
    });
    draw(&mut cx);
    view.read_with(cx, |view: &AppView, _| {
        assert!(view.conflict_view.open && view.conflict_view.selected.is_some());
    });

    press(&mut cx, "escape");
    view.read_with(cx, |view: &AppView, _| {
        assert_eq!(
            view.conflict_view.selected, None,
            "first Escape must close the conflict workspace"
        );
        assert_eq!(view.conflict_view.document, None);
        assert!(
            view.conflict_view.open,
            "first Escape must leave the conflict pane open"
        );
        assert_eq!(
            view.selected.as_deref(),
            Some(node.as_str()),
            "first Escape must not clear the node selection"
        );
    });

    press(&mut cx, "escape");
    view.read_with(cx, |view: &AppView, _| {
        assert_eq!(
            view.selected, None,
            "second Escape (workspace already closed) must clear the node selection"
        );
    });
}

#[gpui::test]
fn plain_c_key_toggles_conflicts_headless(cx: &mut gpui::TestAppContext) {
    if !git_available() {
        println!("skip: git");
        return;
    }
    init(cx);
    let fixture = two_file_git_fixture("c-key");
    let (view, mut cx) = conflict_window(cx, fixture.root.clone());
    draw(&mut cx);

    press(&mut cx, "c");
    view.read_with(cx, |view: &AppView, _| {
        assert!(view.conflict_view.open, "plain c must open conflict mode");
    });
    press(&mut cx, "c");
    view.read_with(cx, |view: &AppView, _| {
        assert!(!view.conflict_view.open, "plain c again must close conflict mode");
    });
}

#[gpui::test]
fn toolbar_conflicts_button_is_rendered_and_toggles(cx: &mut gpui::TestAppContext) {
    use gpui::test::TestWindowExt as _;
    if !git_available() {
        println!("skip: git");
        return;
    }
    init(cx);
    let fixture = two_file_git_fixture("toolbar");
    let (view, mut cx) = conflict_window(cx, fixture.root.clone());
    draw(&mut cx);

    let paths = rendered_paths(&mut cx);
    assert!(
        paths.iter().any(|path| path.contains("conflicts-toggle")),
        "toolbar must render a conflicts-toggle button when conflicts exist: {paths:?}"
    );

    cx.update(|window, cx| window.click("conflicts-toggle", cx));
    view.read_with(cx, |view: &AppView, _| {
        assert!(
            view.conflict_view.open,
            "clicking conflicts-toggle must open conflict mode"
        );
    });
}

#[gpui::test]
fn reconcile_after_load_reloads_still_present_and_resolves_gone(
    cx: &mut gpui::TestAppContext,
) {
    if !git_available() {
        println!("skip: git");
        return;
    }
    init(cx);
    let fixture = two_file_git_fixture("reconcile");
    let (view, mut cx) = conflict_window(cx, fixture.root.clone());
    draw(&mut cx);

    view.update(cx, |view, cx| {
        view.toggle_conflicts(cx);
        view.select_conflict("f.txt", cx);
    });
    let fresh = view.read_with(cx, |view: &AppView, _| {
        view.model.clone().expect("fixture model")
    });

    // Still present: the document reloads from disk (working text changed).
    fixture.write("f.txt", "changed-working-text\n");
    let fresh_still = fresh.clone();
    view.update(cx, |view, cx| {
        view.reconcile_conflicts_after_load(&fresh_still);
        cx.notify();
    });
    view.read_with(cx, |view: &AppView, _| {
        assert!(view.conflict_view.open, "reconcile keeps conflict mode open");
        assert_eq!(view.conflict_view.selected.as_deref(), Some("f.txt"));
        let doc = view
            .conflict_view
            .document
            .as_ref()
            .expect("still-present conflict must reload its document");
        assert!(
            doc.raw.as_deref().is_some_and(|raw| raw.contains("changed-working-text")),
            "reloaded document must reflect the new working text: {:?}",
            doc.raw
        );
    });

    // Gone: workspace closes with a `resolved <path>` notice, mode stays open.
    let mut gone = fresh;
    gone.conflicts = ConflictState::Clean;
    view.update(cx, |view, cx| {
        view.reconcile_conflicts_after_load(&gone);
        cx.notify();
    });
    view.read_with(cx, |view: &AppView, _| {
        assert!(view.conflict_view.open, "reconcile keeps conflict mode open");
        assert_eq!(view.conflict_view.selected, None, "gone conflict clears selection");
        assert_eq!(view.conflict_view.document, None, "gone conflict clears document");
        assert_eq!(view.conflict_view.error, None, "gone conflict clears error");
        let notice = view
            .conflict_view
            .notice
            .as_deref()
            .expect("gone conflict must set a resolved notice");
        assert!(
            notice.contains("resolved") && notice.contains("f.txt"),
            "notice must name the resolution: {notice:?}"
        );
    });
}

#[gpui::test]
fn open_conflict_editor_opens_existing_file(cx: &mut gpui::TestAppContext) {
    if !git_available() {
        println!("skip: git");
        return;
    }
    init(cx);
    let fixture = two_file_git_fixture("editor-open");
    let (view, mut cx) = conflict_window(cx, fixture.root.clone());
    draw(&mut cx);

    view.update(cx, |view, cx| {
        view.toggle_conflicts(cx);
        view.select_conflict("f.txt", cx);
    });
    let view_for_key = view.clone();
    cx.update(|window, cx| {
        view_for_key.update(cx, |view, cx| view.open_conflict_editor(window, cx));
    });
    view.read_with(cx, |view: &AppView, _| {
        assert!(
            view.editor.is_some(),
            "open_conflict_editor on an existing working file must open the editor"
        );
    });
}

#[gpui::test]
fn open_conflict_editor_absent_file_sets_notice_and_opens_nothing(
    cx: &mut gpui::TestAppContext,
) {
    if !git_available() {
        println!("skip: git");
        return;
    }
    init(cx);
    let fixture = two_file_git_fixture("editor-absent");
    let (view, mut cx) = conflict_window(cx, fixture.root.clone());
    draw(&mut cx);

    view.update(cx, |view, cx| {
        view.toggle_conflicts(cx);
        view.select_conflict("f.txt", cx);
    });
    fs::remove_file(fixture.path().join("f.txt")).expect("remove working file");
    let view_for_key = view.clone();
    cx.update(|window, cx| {
        view_for_key.update(cx, |view, cx| view.open_conflict_editor(window, cx));
    });
    view.read_with(cx, |view: &AppView, _| {
        assert!(view.editor.is_none(), "absent working file must not open an editor");
        assert!(
            view.conflict_view.notice.is_some()
                || view.conflict_view.error.is_some()
                || view.notice.is_some(),
            "absent working file must set a notice/error (conflict notice={:?}, conflict error={:?}, view notice={:?})",
            view.conflict_view.notice,
            view.conflict_view.error,
            view.notice
        );
    });
}

// ---------------------------------------------------------------------------
// Source wiring: toolbar/actions menu, left pane, centre overlay, bodies.

fn source_of(name: &str) -> String {
    fs::read_to_string(format!("{}/src/{name}", env!("CARGO_MANIFEST_DIR")))
        .unwrap_or_else(|error| panic!("read src/{name}: {error}"))
}

fn slice_between<'a>(source: &'a str, start: &str, end: &str) -> &'a str {
    let at = source
        .find(start)
        .unwrap_or_else(|| panic!("missing {start:?}"));
    let rest = &source[at..];
    let stop = rest
        .find(end)
        .unwrap_or_else(|| panic!("missing end {end:?} after {start:?}"));
    &rest[..stop]
}

#[test]
fn conflict_ui_source_wires_toolbar_actions_panes_and_overlay() {
    let view_src = source_of("view.rs");
    let panels_src = source_of("panels.rs");
    let conflict_src = source_of("conflict_view.rs");
    let conflict_lower = conflict_src.to_lowercase();

    // Toolbar button + actions-menu row in panels.rs.
    for needle in [
        "\"conflicts-toggle\"",
        "toggle_conflicts",
        "conflicts (",
        "(c)",
    ] {
        assert!(
            panels_src.contains(needle),
            "panels.rs must contain {needle:?} for the conflicts toolbar/actions UI"
        );
    }

    // Render wiring in view.rs: left pane + centre workspace + reload hook.
    let render = slice_between(&view_src, "fn render(&mut self", "pub enum Intent");
    for needle in ["render_conflict_list", "render_conflict_workspace", "conflict_view.open"] {
        assert!(
            render.contains(needle),
            "AppView::render must wire {needle:?}: render slice missing it"
        );
    }
    let apply_load = slice_between(&view_src, "fn apply_load(", "fn toggle_diff(");
    assert!(
        apply_load.contains("reconcile_conflicts_after_load"),
        "apply_load must reconcile conflicts after a reload: {apply_load:?}"
    );
    let on_key = slice_between(&view_src, "fn on_key(", "impl Render for AppView");
    assert!(
        on_key.contains("ToggleConflicts") && on_key.contains("toggle_conflicts"),
        "on_key must route Intent::ToggleConflicts to toggle_conflicts: {on_key:?}"
    );

    // Conflict list + workspace bodies in conflict_view.rs.
    for needle in [
        "select a conflict",
        "no unresolved conflicts",
        "no repository",
        "binary",
        "too large",
        "records",
        "rationales",
        "claims",
        "open in editor",
    ] {
        assert!(
            conflict_lower.contains(needle),
            "conflict_view.rs must paint {needle:?}"
        );
    }
    assert!(
        conflict_src.contains('\u{2715}'),
        "conflict workspace/list must have a \u{2715} close button"
    );
}

// ---------------------------------------------------------------------------
// Judge probes for edges the red suite did not pin.

#[gpui::test]
fn judge_open_conflict_editor_refuses_escaping_path(cx: &mut gpui::TestAppContext) {
    if !git_available() {
        println!("skip: git");
        return;
    }
    init(cx);
    let fixture = two_file_git_fixture("judge-editor-escape");
    let outside_name = format!(
        "deccy-gui-outside-{}-{}.txt",
        std::process::id(),
        NEXT_DIR.fetch_add(1, Ordering::Relaxed)
    );
    let outside = fixture.path().parent().expect("fixture parent").join(&outside_name);
    fs::write(&outside, "outside secret\n").expect("write outside file");
    let (view, mut cx) = conflict_window(cx, fixture.root.clone());
    draw(&mut cx);
    view.update(cx, |view, cx| {
        view.toggle_conflicts(cx);
        view.select_conflict(&format!("../{outside_name}"), cx);
    });
    let view_for_key = view.clone();
    cx.update(|window, cx| {
        view_for_key.update(cx, |view, cx| view.open_conflict_editor(window, cx));
    });
    let opened = view.read_with(cx, |view: &AppView, _| view.editor.is_some());
    let _ = fs::remove_file(&outside);
    assert!(
        !opened,
        "open_conflict_editor must refuse a path escaping the root (../ was selected and load-refused)"
    );
}

#[gpui::test]
fn judge_select_conflict_from_diff_mode_keeps_modes_mutually_exclusive(
    cx: &mut gpui::TestAppContext,
) {
    if !git_available() {
        println!("skip: git");
        return;
    }
    init(cx);
    let fixture = two_file_git_fixture("judge-select-from-diff");
    let (view, mut cx) = conflict_window(cx, fixture.root.clone());
    draw(&mut cx);
    view.update(cx, |view, cx| {
        view.toggle_diff(cx);
        view.diff_text_viewer = Some("f.txt".to_string());
        view.select_conflict("f.txt", cx);
    });
    view.read_with(cx, |view: &AppView, _| {
        assert!(view.conflict_view.open, "select_conflict must open conflict mode");
        assert!(
            view.diff.is_none(),
            "entering conflict mode via select_conflict must leave diff mode"
        );
        assert_eq!(
            view.diff_text_viewer, None,
            "entering conflict mode via select_conflict must drop the text-diff viewer"
        );
        assert!(
            view.conflict_view.document.is_some(),
            "select_conflict must still load the document"
        );
    });
}

#[gpui::test]
fn judge_conflict_mode_renders_without_model_and_none_backend_errors(
    cx: &mut gpui::TestAppContext,
) {
    init(cx);
    let root = unique_root("judge-no-model");
    let (view, mut cx) = conflict_window(cx, root.clone());
    draw(&mut cx);
    view.update(cx, |view, cx| view.toggle_conflicts(cx));
    draw(&mut cx);
    let paths = rendered_paths(&mut cx);
    assert!(
        paths.iter().any(|p| p.contains("conflict-list")),
        "conflict list must render with no model: {paths:?}"
    );
    assert!(
        paths.iter().any(|p| p.contains("conflict-workspace")),
        "conflict workspace must render with no document/model: {paths:?}"
    );
    view.update(cx, |view, cx| view.select_conflict("f.txt", cx));
    draw(&mut cx);
    view.read_with(cx, |view: &AppView, _| {
        assert_eq!(view.model, None, "fixture dir has no store/model");
        assert_eq!(view.conflict_view.document, None, "None backend must not load a document");
        assert!(
            view.conflict_view.error.is_some(),
            "None backend select must store an error"
        );
    });
    let _ = fs::remove_dir_all(&root);
}

#[gpui::test]
fn judge_select_conflict_loads_path_with_spaces(cx: &mut gpui::TestAppContext) {
    if !git_available() {
        println!("skip: git");
        return;
    }
    init(cx);
    let fixture = make_git_fixture(
        "judge-space-path",
        &[("space file.txt", "base-sp\n", "main-sp\n", "side-sp\n")],
    );
    let (view, mut cx) = conflict_window(cx, fixture.root.clone());
    draw(&mut cx);
    view.update(cx, |view, cx| {
        view.toggle_conflicts(cx);
        view.select_conflict("space file.txt", cx);
    });
    view.read_with(cx, |view: &AppView, _| {
        let doc = view
            .conflict_view
            .document
            .as_ref()
            .expect("space path must load its document");
        assert_eq!(doc.path, "space file.txt");
        assert!(
            doc.raw.as_deref().is_some_and(|raw| raw.contains("main-sp")),
            "space path raw: {:?}",
            doc.raw
        );
    });
}

#[gpui::test]
fn judge_escape_with_editor_open_closes_editor_before_conflict_workspace(
    cx: &mut gpui::TestAppContext,
) {
    if !git_available() {
        println!("skip: git");
        return;
    }
    init(cx);
    let fixture = two_file_git_fixture("judge-escape-editor");
    let (view, mut cx) = conflict_window(cx, fixture.root.clone());
    draw(&mut cx);
    view.update(cx, |view, cx| {
        view.toggle_conflicts(cx);
        view.select_conflict("f.txt", cx);
    });
    let view_for_key = view.clone();
    cx.update(|window, cx| {
        view_for_key.update(cx, |view, cx| view.open_conflict_editor(window, cx));
    });
    draw(&mut cx);
    press(&mut cx, "escape");
    view.read_with(cx, |view: &AppView, _| {
        assert!(view.editor.is_none(), "first Escape must close the editor");
        assert!(
            view.conflict_view.open && view.conflict_view.selected.as_deref() == Some("f.txt"),
            "first Escape (editor) must not close the conflict workspace"
        );
    });
    press(&mut cx, "escape");
    view.read_with(cx, |view: &AppView, _| {
        assert_eq!(
            view.conflict_view.selected, None,
            "second Escape must close the conflict workspace"
        );
        assert!(view.conflict_view.open, "conflict mode stays open");
    });
}

#[gpui::test]
fn judge_refresh_button_reload_reconciles_resolved_conflict(
    cx: &mut gpui::TestAppContext,
) {
    use gpui::test::TestWindowExt as _;
    if !git_available() {
        println!("skip: git");
        return;
    }
    init(cx);
    let fixture = two_file_git_fixture("judge-refresh");
    let (view, mut cx) = conflict_window(cx, fixture.root.clone());
    draw(&mut cx);
    view.update(cx, |view, cx| {
        view.toggle_conflicts(cx);
        view.select_conflict("f.txt", cx);
    });
    // Resolve f.txt on disk for real; g.txt remains conflicted.
    fixture.write("f.txt", "clean-f\n");
    git(fixture.path(), &["add", "f.txt"]);
    cx.update(|window, cx| window.click("conflict-refresh", cx));
    cx.run_until_parked();
    draw(&mut cx);
    view.read_with(cx, |view: &AppView, _| {
        assert!(view.conflict_view.open, "reload keeps conflict mode open");
        assert_eq!(
            view.conflict_view.selected, None,
            "resolved conflict must clear the workspace selection after a real reload"
        );
        assert_eq!(view.conflict_view.document, None);
        let notice = view
            .conflict_view
            .notice
            .as_deref()
            .expect("gone conflict must set a resolved notice after real reload");
        assert!(
            notice.contains("resolved") && notice.contains("f.txt"),
            "notice: {notice:?}"
        );
    });
}

#[gpui::test]
fn judge_conflict_left_pane_and_rail_have_bounds_with_selection(
    cx: &mut gpui::TestAppContext,
) {
    if !git_available() {
        println!("skip: git");
        return;
    }
    init(cx);
    let fixture = two_file_git_fixture("judge-panes-bounds");
    let node = fixture.node.clone();
    let (view, mut cx) = conflict_window(cx, fixture.root.clone());
    draw(&mut cx);
    view.update(cx, |view, cx| {
        view.select(node, cx);
        view.toggle_conflicts(cx);
        view.select_conflict("f.txt", cx);
    });
    cx.run_until_parked();
    draw(&mut cx);
    cx.run_until_parked();
    draw(&mut cx);
    use gpui::test::TestQueryExt as _;
    let sized: Vec<(String, f32, f32)> = cx.update(|window, _| {
        window
            .elements()
            .iter()
            .map(|e| {
                (
                    format!("{:?}", e.path()),
                    f32::from(e.bounds().size.width),
                    f32::from(e.bounds().size.height),
                )
            })
            .collect()
    });
    let has_sized = |needle: &str| {
        sized
            .iter()
            .any(|(p, w, h)| p.contains(needle) && *w > 0. && *h > 0.)
    };
    assert!(has_sized("conflict-list"), "left conflict pane must have size: {sized:?}");
    assert!(has_sized("conflict-workspace"), "centre workspace must have size: {sized:?}");
    assert!(has_sized("rail-tabs"), "right rail must have size with selection: {sized:?}");
}
