//! Stage 4 (red) tests: conflict resolution management UI.
//!
//! Pins the contract green must implement: `AppView::take_conflict_side` /
//! `mark_conflict_resolved` / `resolve_conflict_with_bytes` wiring the
//! native `conflicts` resolution API into conflict mode (sync on the UI
//! thread, busy-guarded, notice/error lifecycle through reload), plus the
//! workspace `take side` / `mark resolved` buttons. Real temporary git (and
//! jj) conflicted repositories throughout. Expected to fail against the
//! no-op skeleton.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use deccy::vcs::Backend;

use crate::agent_ui::AgentStatus;
use crate::conflict_view;
use crate::conflicts::SideState;
use crate::view::AppView;

static NEXT_DIR: AtomicUsize = AtomicUsize::new(0);

fn unique_root(name: &str) -> PathBuf {
    let unique = format!(
        "deccy-gui-conflict-mgmt-{name}-{}-{}",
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
// Real git/jj conflicted fixtures with a minimal deccy store.

struct Fixture {
    root: PathBuf,
    #[allow(dead_code)]
    node: String,
}

impl Fixture {
    fn path(&self) -> &Path {
        &self.root
    }
    fn write(&self, relative: &str, text: &str) {
        write_at(&self.root, relative, text);
    }
    fn read(&self, relative: &str) -> Vec<u8> {
        fs::read(self.root.join(relative)).expect("read fixture file")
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
fn git_may_fail(root: &Path, args: &[&str]) -> bool {
    git_output(root, args).status.success()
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

/// Snapshot the jj working copy (no `--ignore-working-copy`), then list
/// conflicts read-only. "" when jj reports there are none.
fn jj_resolve_list(root: &Path) -> String {
    jj(root, &["status"]);
    let out = jj_output(root, &["resolve", "--list", "-r", "@", "--ignore-working-copy"]);
    if out.status.success() {
        String::from_utf8_lossy(&out.stdout).to_string()
    } else {
        let stderr = String::from_utf8_lossy(&out.stderr).to_string();
        assert!(
            stderr.contains("No conflicts found") || String::from_utf8_lossy(&out.stdout).contains("No conflicts found"),
            "jj resolve --list failed: {stderr}"
        );
        String::new()
    }
}
fn jj_still_lists(root: &Path, path: &str) -> bool {
    jj_resolve_list(root)
        .lines()
        .any(|line| line.split_whitespace().next() == Some(path))
}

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
    assert!(
        !git_may_fail(&root, &["merge", "side"]),
        "fixture merge must conflict"
    );
    let node = write_store(&root);
    Fixture { root, node }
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

/// Modify/delete: main (ours, side 0) deletes f.txt, side (theirs, side 1)
/// modifies it. Stage 2 is absent.
fn make_git_modify_delete_fixture(name: &str) -> Fixture {
    let root = unique_root(name);
    git(&root, &["init", "--initial-branch=main", "."]);
    write_at(&root, "f.txt", "base\n");
    git(&root, &["add", "-A"]);
    git(&root, &["commit", "-m", "base"]);
    git(&root, &["checkout", "-b", "side"]);
    write_at(&root, "f.txt", "side\n");
    git(&root, &["add", "-A"]);
    git(&root, &["commit", "-m", "side"]);
    git(&root, &["checkout", "main"]);
    fs::remove_file(root.join("f.txt")).expect("delete f.txt on main");
    git(&root, &["add", "-A"]);
    git(&root, &["commit", "-m", "delete"]);
    assert!(
        !git_may_fail(&root, &["merge", "side"]),
        "fixture merge must conflict (modify/delete)"
    );
    let unmerged = git(&root, &["ls-files", "-u", "--", "f.txt"]);
    assert!(unmerged.contains(" 3\t"), "stage3 present: {unmerged}");
    assert!(!unmerged.contains(" 2\t"), "no stage2 (ours deleted): {unmerged}");
    let node = write_store(&root);
    Fixture { root, node }
}

/// Real jj conflict: diverge `sides` children of a "base" commit, each
/// rewriting f.txt to "<label>\n"; merge them into @.
fn make_jj_fixture(name: &str, sides: usize) -> Fixture {
    assert!((2..=3).contains(&sides));
    let root = unique_root(name);
    jj(&root, &["git", "init", "."]);
    write_at(&root, "f.txt", "base\n");
    jj(&root, &["describe", "-m", "base"]);
    let labels: Vec<&str> = ["A", "B", "C"][..sides].to_vec();
    for (i, label) in labels.iter().enumerate() {
        if i == 0 {
            jj(&root, &["new", "-m", label]);
        } else {
            jj(&root, &["new", "@-", "-m", label]);
        }
        write_at(&root, "f.txt", &format!("{label}\n"));
        jj(
            &root,
            &[
                "bookmark",
                "create",
                &format!("side-{}", label.to_lowercase()),
                "-r",
                "@",
            ],
        );
    }
    let bookmarks: Vec<String> = labels
        .iter()
        .map(|label| format!("side-{}", label.to_lowercase()))
        .collect();
    let mut args: Vec<&str> = vec!["new"];
    args.extend(bookmarks.iter().map(String::as_str));
    args.extend(["-m", "merge"]);
    jj(&root, &args);
    let listed = jj_output(&root, &["resolve", "--list", "-r", "@", "--ignore-working-copy"]);
    assert!(
        String::from_utf8_lossy(&listed.stdout).contains("-sided conflict"),
        "jj fixture must be conflicted"
    );
    let node = write_store(&root);
    Fixture { root, node }
}

fn git_unmerged(root: &Path, path: &str) -> String {
    git(root, &["ls-files", "-u", "--", path])
}

fn conflict_paths(view: &AppView) -> Vec<String> {
    view.model
        .as_ref()
        .map(|model| {
            conflict_view::rows(model)
                .iter()
                .map(|row| row.path.clone())
                .collect()
        })
        .unwrap_or_default()
}

// ---------------------------------------------------------------------------
// Headless window plumbing (mirrors conflict_ui_tests).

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

fn settle(cx: &mut gpui::VisualTestContext) {
    cx.run_until_parked();
    draw(cx);
    cx.run_until_parked();
    draw(cx);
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

/// A `("conflict-take-side", index)` element id in rendered-path debug
/// form (`NamedInteger("conflict-take-side", 0)`) or display form
/// (`conflict-take-side-0`).
fn has_take_side(paths: &[String], index: usize) -> bool {
    let debug = format!("NamedInteger(\"conflict-take-side\", {index})");
    let display = format!("conflict-take-side-{index}");
    paths
        .iter()
        .any(|path| path.contains(&debug) || path.contains(&display))
}

fn select_f_git(cx: &mut gpui::VisualTestContext, view: &gpui::Entity<AppView>) {
    view.update(cx, |view, cx| {
        view.toggle_conflicts(cx);
        view.select_conflict("f.txt", cx);
    });
    draw(cx);
}

// ---------------------------------------------------------------------------
// 1. Git whole-side resolution via the direct method.

#[gpui::test]
fn git_take_side_direct_resolves_ours_keeps_mode_and_notice_lifecycle(
    cx: &mut gpui::TestAppContext,
) {
    if !git_available() {
        println!("skip: git");
        return;
    }
    init(cx);
    let fixture = two_file_git_fixture("take-direct");
    let (view, mut cx) = conflict_window(cx, fixture.root.clone());
    draw(&mut cx);
    select_f_git(&mut cx, &view);

    view.update(cx, |view, cx| view.take_conflict_side(0, cx));

    // Resolution is synchronous on the UI thread: the exact side bytes are
    // on disk and staged before any async reload lands.
    assert_eq!(
        fixture.read("f.txt"),
        b"main-f\n",
        "take_conflict_side(0) must synchronously write the ours bytes"
    );
    assert_eq!(
        git_unmerged(fixture.path(), "f.txt"),
        "",
        "f.txt must no longer be unmerged right after take side"
    );

    settle(&mut cx);
    draw(&mut cx);
    view.read_with(cx, |view: &AppView, _| {
        assert!(view.conflict_view.open, "conflict mode must stay open after resolving one of two");
        assert_eq!(
            view.conflict_view.selected, None,
            "resolved conflict selection must clear after reload/reconcile"
        );
        assert_eq!(view.conflict_view.document, None, "resolved workspace document must clear");
        assert_eq!(view.conflict_view.error, None, "successful take must clear error");
        let notice = view
            .conflict_view
            .notice
            .as_deref()
            .expect("successful take must leave a resolved notice after reload");
        assert!(
            notice.contains("resolved") && notice.contains("f.txt"),
            "notice must name the resolution and survive reload: {notice:?}"
        );
        let paths = conflict_paths(view);
        assert_eq!(paths.len(), 1, "row count must drop by one: {paths:?}");
        assert_eq!(paths.first().map(String::as_str), Some("g.txt"), "g.txt remains: {paths:?}");
    });

    // Notice lifecycle: a fresh select_conflict clears notice/error again.
    view.update(cx, |view, cx| view.select_conflict("g.txt", cx));
    view.read_with(cx, |view: &AppView, _| {
        assert_eq!(view.conflict_view.selected.as_deref(), Some("g.txt"));
        assert_eq!(view.conflict_view.notice, None, "select_conflict must clear the old notice");
        assert_eq!(view.conflict_view.error, None, "select_conflict must clear the old error");
        assert!(view.conflict_view.document.is_some(), "selecting g.txt must load its document");
    });
}

// ---------------------------------------------------------------------------
// 1b. Git whole-side resolution via the rendered button click.

#[gpui::test]
fn git_clicking_take_side_button_resolves_theirs(cx: &mut gpui::TestAppContext) {
    use gpui::test::TestWindowExt as _;
    if !git_available() {
        println!("skip: git");
        return;
    }
    init(cx);
    let fixture = two_file_git_fixture("take-click");
    let (view, mut cx) = conflict_window(cx, fixture.root.clone());
    draw(&mut cx);
    select_f_git(&mut cx, &view);

    let paths = rendered_paths(&mut cx);
    assert!(
        has_take_side(&paths, 0),
        "workspace must render a take-side button for side 0: {paths:?}"
    );
    assert!(
        has_take_side(&paths, 1),
        "workspace must render a take-side button for side 1: {paths:?}"
    );
    assert!(
        paths.iter().any(|p| p.contains("conflict-mark-resolved")),
        "workspace must render a mark-resolved button: {paths:?}"
    );

    cx.update(|window, cx| window.click(("conflict-take-side", 1usize), cx));

    assert_eq!(
        fixture.read("f.txt"),
        b"side-f\n",
        "clicking conflict-take-side-1 must synchronously write the theirs bytes"
    );
    assert_eq!(git_unmerged(fixture.path(), "f.txt"), "", "f.txt must be resolved after click");

    settle(&mut cx);
    view.read_with(cx, |view: &AppView, _| {
        assert!(view.conflict_view.open, "conflict mode stays open after button resolution");
        assert_eq!(view.conflict_view.selected, None, "selection clears after click resolution + reload");
        assert_eq!(view.conflict_view.error, None);
        let notice = view
            .conflict_view
            .notice
            .as_deref()
            .expect("button resolution must leave a resolved notice");
        assert!(notice.contains("resolved") && notice.contains("f.txt"), "notice: {notice:?}");
        assert_eq!(conflict_paths(view), vec!["g.txt".to_string()], "only g.txt remains");
    });
}

// ---------------------------------------------------------------------------
// 2. Git absent side (modify/delete) take deletes the file.

#[gpui::test]
fn git_absent_side_take_deletes_file_and_resolves(cx: &mut gpui::TestAppContext) {
    if !git_available() {
        println!("skip: git");
        return;
    }
    init(cx);
    let fixture = make_git_modify_delete_fixture("absent-side");
    let (view, mut cx) = conflict_window(cx, fixture.root.clone());
    draw(&mut cx);
    select_f_git(&mut cx, &view);
    view.read_with(cx, |view: &AppView, _| {
        let doc = view.conflict_view.document.as_ref().expect("modify/delete document must load");
        assert_eq!(doc.sides.len(), 2, "git sides: {:?}", doc.sides);
        assert_eq!(doc.sides[0].state, SideState::Absent, "ours (side 0) deleted the file: {:?}", doc.sides[0]);
        assert!(
            matches!(doc.sides[1].state, SideState::Present(ref bytes) if bytes == b"side\n"),
            "theirs (side 1) present: {:?}",
            doc.sides[1]
        );
    });

    view.update(cx, |view, cx| view.take_conflict_side(0, cx));
    assert!(
        !fixture.path().join("f.txt").exists(),
        "taking the absent side must remove the working file"
    );
    assert_eq!(git_unmerged(fixture.path(), "f.txt"), "", "index must be clean after absent take");

    settle(&mut cx);
    view.read_with(cx, |view: &AppView, _| {
        assert!(view.conflict_view.open, "conflict mode stays open");
        assert_eq!(view.conflict_view.selected, None, "selection clears after absent-side resolution");
        assert_eq!(view.conflict_view.error, None);
        let notice = view.conflict_view.notice.as_deref().expect("resolved notice");
        assert!(notice.contains("resolved") && notice.contains("f.txt"), "notice: {notice:?}");
    });
}

// ---------------------------------------------------------------------------
// 3. Git mark_resolved after a manual edit.

#[gpui::test]
fn git_mark_resolved_after_manual_clean_edit(cx: &mut gpui::TestAppContext) {
    if !git_available() {
        println!("skip: git");
        return;
    }
    init(cx);
    let fixture = two_file_git_fixture("mark-resolved");
    let (view, mut cx) = conflict_window(cx, fixture.root.clone());
    draw(&mut cx);
    select_f_git(&mut cx, &view);

    // Manual edit on disk, deliberately NOT staged.
    fixture.write("f.txt", "clean-f\n");
    assert!(
        !git_unmerged(fixture.path(), "f.txt").is_empty(),
        "fixture must still be unmerged before mark resolved"
    );

    view.update(cx, |view, cx| view.mark_conflict_resolved(cx));
    assert_eq!(fixture.read("f.txt"), b"clean-f\n", "mark resolved must not rewrite the file");
    assert_eq!(git_unmerged(fixture.path(), "f.txt"), "", "mark resolved must stage the cleaned file");

    settle(&mut cx);
    view.read_with(cx, |view: &AppView, _| {
        assert!(view.conflict_view.open);
        assert_eq!(view.conflict_view.selected, None, "selection clears after mark resolved + reload");
        assert_eq!(view.conflict_view.document, None);
        assert_eq!(view.conflict_view.error, None);
        let notice = view.conflict_view.notice.as_deref().expect("resolved notice after mark resolved");
        assert!(notice.contains("resolved") && notice.contains("f.txt"), "notice: {notice:?}");
        assert_eq!(conflict_paths(view), vec!["g.txt".to_string()], "g.txt remains conflicted");
    });
}

// ---------------------------------------------------------------------------
// 4. Git resolve_with_bytes: Some stages exact bytes, None deletes.

#[gpui::test]
fn git_resolve_with_bytes_some_stages_exact_bytes(cx: &mut gpui::TestAppContext) {
    if !git_available() {
        println!("skip: git");
        return;
    }
    init(cx);

    // Some(merged) writes/replaces and stages the exact bytes.
    let fixture = two_file_git_fixture("bytes-some");
    let (view, mut cx) = conflict_window(cx, fixture.root.clone());
    draw(&mut cx);
    select_f_git(&mut cx, &view);
    view.update(cx, |view, cx| {
        view.resolve_conflict_with_bytes(Some(b"merged\n".to_vec()), cx);
    });
    assert_eq!(fixture.read("f.txt"), b"merged\n", "resolve_with_bytes(Some) must write exact bytes");
    assert_eq!(git(fixture.path(), &["show", ":f.txt"]), "merged\n", "merged bytes must be staged");
    assert_eq!(git_unmerged(fixture.path(), "f.txt"), "");
    settle(&mut cx);
    view.read_with(cx, |view: &AppView, _| {
        assert_eq!(view.conflict_view.selected, None, "selection clears after bytes resolution + reload");
        assert_eq!(view.conflict_view.error, None);
        let notice = view.conflict_view.notice.as_deref().expect("resolved notice");
        assert!(notice.contains("resolved") && notice.contains("f.txt"), "notice: {notice:?}");
    });
}

#[gpui::test]
fn git_resolve_with_bytes_none_deletes(cx: &mut gpui::TestAppContext) {
    if !git_available() {
        println!("skip: git");
        return;
    }
    init(cx);
    // None deletes the working file and unstages it.
    let fixture = two_file_git_fixture("bytes-none");
    let (view, mut cx) = conflict_window(cx, fixture.root.clone());
    draw(&mut cx);
    select_f_git(&mut cx, &view);
    view.update(cx, |view, cx| view.resolve_conflict_with_bytes(None, cx));
    assert!(!fixture.path().join("f.txt").exists(), "resolve_with_bytes(None) must delete the file");
    assert_eq!(git_unmerged(fixture.path(), "f.txt"), "");
    assert_eq!(git(fixture.path(), &["ls-files", "--", "f.txt"]), "", "deleted path must leave the index");
    settle(&mut cx);
    view.read_with(cx, |view: &AppView, _| {
        assert_eq!(view.conflict_view.selected, None);
        assert_eq!(view.conflict_view.error, None);
        let notice = view.conflict_view.notice.as_deref().expect("resolved notice for deletion");
        assert!(notice.contains("resolved") && notice.contains("f.txt"), "notice: {notice:?}");
    });
}

// ---------------------------------------------------------------------------
// 5. Git failures: out-of-range side and escaping path.

#[gpui::test]
fn git_resolution_failures_error_without_writing(cx: &mut gpui::TestAppContext) {
    if !git_available() {
        println!("skip: git");
        return;
    }
    init(cx);
    let fixture = two_file_git_fixture("failures");
    let outside_name = format!(
        "deccy-gui-mgmt-outside-{}-{}.txt",
        std::process::id(),
        NEXT_DIR.fetch_add(1, Ordering::Relaxed)
    );
    let outside = fixture
        .path()
        .parent()
        .expect("fixture parent")
        .join(&outside_name);
    fs::write(&outside, "outside secret\n").expect("write outside file");
    let (view, mut cx) = conflict_window(cx, fixture.root.clone());
    draw(&mut cx);
    select_f_git(&mut cx, &view);
    let before = fixture.read("f.txt");

    // Out-of-range side index: refusal surfaced as error, nothing written.
    view.update(cx, |view, cx| {
        view.conflict_view.error = None;
        view.conflict_view.notice = None;
        view.take_conflict_side(99, cx);
    });
    view.read_with(cx, |view: &AppView, _| {
        assert_eq!(view.conflict_view.selected.as_deref(), Some("f.txt"), "failed take keeps the selection");
        assert_eq!(view.conflict_view.notice, None, "failed take must clear notice");
        let error = view
            .conflict_view
            .error
            .as_deref()
            .expect("out-of-range take must set an error");
        assert!(!error.is_empty(), "error must carry the refusal");
        assert!(
            error.contains("99") || error.contains("side") || error.contains("exist"),
            "error must describe the bad side index: {error:?}"
        );
    });
    assert_eq!(fixture.read("f.txt"), before, "out-of-range take must leave the file untouched");
    assert!(
        !git_unmerged(fixture.path(), "f.txt").is_empty(),
        "f.txt must still be conflicted after the refused take"
    );

    // Escaping path: selecting ../outside.txt (an error doc) then taking a
    // side must refuse without touching the outside file.
    view.update(cx, |view, cx| {
        view.select_conflict(&format!("../{outside_name}"), cx);
        view.conflict_view.error = None;
        view.conflict_view.notice = None;
        view.take_conflict_side(0, cx);
    });
    view.read_with(cx, |view: &AppView, _| {
        assert_eq!(view.conflict_view.notice, None, "refused escaping take must clear notice");
        assert!(
            view.conflict_view.error.is_some(),
            "escaping take must set an error (got notice={:?})",
            view.conflict_view.notice
        );
    });
    let outside_after = fs::read_to_string(&outside).expect("outside file still readable");
    let _ = fs::remove_file(&outside);
    assert_eq!(outside_after, "outside secret\n", "outside file must not be modified");
    assert_eq!(fixture.read("f.txt"), before, "real conflict file must be untouched by the escaping take");
}

// ---------------------------------------------------------------------------
// 6. Jj takes: 2-sided and 3-sided (third side beyond any builtin tool).

#[gpui::test]
fn jj_take_side_two_sided_resolves_exact_bytes(cx: &mut gpui::TestAppContext) {
    if !jj_available() {
        println!("skip: jj");
        return;
    }
    init(cx);
    let fixture = make_jj_fixture("jj-take2", 2);
    let (view, mut cx) = conflict_window(cx, fixture.root.clone());
    draw(&mut cx);
    select_f_git(&mut cx, &view);
    view.read_with(cx, |view: &AppView, _| {
        let doc = view.conflict_view.document.as_ref().expect("jj document must load");
        assert_eq!(doc.backend, Backend::Jj);
        assert_eq!(doc.sides.len(), 2, "jj sides: {:?}", doc.sides);
    });

    view.update(cx, |view, cx| view.take_conflict_side(1, cx));
    assert_eq!(fixture.read("f.txt"), b"B\n", "taking jj side 1 must write exact B bytes synchronously");
    assert!(!jj_still_lists(fixture.path(), "f.txt"), "jj must no longer list f.txt after the take");

    settle(&mut cx);
    view.read_with(cx, |view: &AppView, _| {
        assert!(view.conflict_view.open, "conflict mode stays open");
        assert_eq!(view.conflict_view.selected, None, "selection clears after jj take + reload");
        assert_eq!(view.conflict_view.document, None);
        assert_eq!(view.conflict_view.error, None);
        let notice = view.conflict_view.notice.as_deref().expect("resolved notice after jj take");
        assert!(notice.contains("resolved") && notice.contains("f.txt"), "notice: {notice:?}");
        assert!(conflict_paths(view).is_empty(), "no conflicts remain: {:?}", conflict_paths(view));
    });
}

#[gpui::test]
fn jj_take_third_side_of_three_sided_resolves(cx: &mut gpui::TestAppContext) {
    if !jj_available() {
        println!("skip: jj");
        return;
    }
    init(cx);
    let fixture = make_jj_fixture("jj-take3", 3);
    let (view, mut cx) = conflict_window(cx, fixture.root.clone());
    draw(&mut cx);
    select_f_git(&mut cx, &view);
    view.read_with(cx, |view: &AppView, _| {
        let doc = view.conflict_view.document.as_ref().expect("3-sided jj document must load");
        assert_eq!(doc.sides.len(), 3, "3-sided jj sides: {:?}", doc.sides);
    });

    view.update(cx, |view, cx| view.take_conflict_side(2, cx));
    assert_eq!(fixture.read("f.txt"), b"C\n", "taking the third jj side must write exact C bytes");
    assert!(!jj_still_lists(fixture.path(), "f.txt"), "jj resolve --list must be clean after third-side take");

    settle(&mut cx);
    view.read_with(cx, |view: &AppView, _| {
        assert!(view.conflict_view.open);
        assert_eq!(view.conflict_view.selected, None, "selection clears after 3-sided take + reload");
        assert_eq!(view.conflict_view.error, None);
        let notice = view.conflict_view.notice.as_deref().expect("resolved notice");
        assert!(notice.contains("resolved") && notice.contains("f.txt"), "notice: {notice:?}");
    });
}

// ---------------------------------------------------------------------------
// 7. Jj Partial outcomes stay selected with a notice; clean mark resolves.

#[gpui::test]
fn jj_partial_and_mark_resolved_lifecycle(cx: &mut gpui::TestAppContext) {
    if !jj_available() {
        println!("skip: jj");
        return;
    }
    init(cx);
    let fixture = make_jj_fixture("jj-partial", 2);
    let (view, mut cx) = conflict_window(cx, fixture.root.clone());
    draw(&mut cx);
    select_f_git(&mut cx, &view);
    let marker_bytes = fixture.read("f.txt");
    assert!(
        String::from_utf8_lossy(&marker_bytes).contains("<<<<<<< conflict"),
        "jj fixture must carry materialized markers"
    );

    // Writing still-conflicted marker text back is a Partial: notice, no
    // error, selection kept, document reloaded showing the markers.
    view.update(cx, |view, cx| {
        view.resolve_conflict_with_bytes(Some(marker_bytes.clone()), cx);
    });
    settle(&mut cx);
    assert_eq!(fixture.read("f.txt"), marker_bytes, "partial bytes were written to disk");
    assert!(
        jj_still_lists(fixture.path(), "f.txt"),
        "jj resolve --list must still list f.txt after a partial resolution"
    );
    view.read_with(cx, |view: &AppView, _| {
        assert_eq!(view.conflict_view.error, None, "partial outcome must not set error");
        let notice = view
            .conflict_view
            .notice
            .as_deref()
            .expect("partial outcome must set a notice");
        let lower = notice.to_lowercase();
        assert!(
            lower.contains("partial") || lower.contains("conflict") || lower.contains("still"),
            "partial notice must explain the path is still conflicted: {notice:?}"
        );
        assert_eq!(
            view.conflict_view.selected.as_deref(),
            Some("f.txt"),
            "partial outcome must keep the selection"
        );
        let doc = view.conflict_view.document.as_ref().expect("partial doc must reload");
        assert!(
            doc.raw.as_deref().is_some_and(|raw| raw.contains("<<<<<<< conflict")),
            "reloaded document raw must reflect the markers: {:?}",
            doc.raw
        );
    });

    // mark_resolved while markers remain is likewise Partial and stays.
    view.update(cx, |view, cx| {
        view.conflict_view.error = None;
        view.conflict_view.notice = None;
        view.mark_conflict_resolved(cx);
    });
    settle(&mut cx);
    view.read_with(cx, |view: &AppView, _| {
        assert_eq!(view.conflict_view.error, None, "mark-resolved partial must not set error");
        let notice = view.conflict_view.notice.as_deref().expect("mark-resolved partial notice");
        let lower = notice.to_lowercase();
        assert!(
            lower.contains("partial") || lower.contains("conflict") || lower.contains("still"),
            "notice: {notice:?}"
        );
        assert_eq!(view.conflict_view.selected.as_deref(), Some("f.txt"), "still selected while markers remain");
    });
    assert!(jj_still_lists(fixture.path(), "f.txt"), "still listed while markers remain");

    // Manually cleaned file + mark_resolved resolves and reloads.
    fixture.write("f.txt", "hand fixed\n");
    view.update(cx, |view, cx| view.mark_conflict_resolved(cx));
    assert!(!jj_still_lists(fixture.path(), "f.txt"), "clean mark-resolved must clear the jj listing");
    settle(&mut cx);
    view.read_with(cx, |view: &AppView, _| {
        assert_eq!(view.conflict_view.selected, None, "selection clears once the cleaned file resolves");
        assert_eq!(view.conflict_view.error, None);
        let notice = view.conflict_view.notice.as_deref().expect("resolved notice");
        assert!(notice.contains("resolved") && notice.contains("f.txt"), "notice: {notice:?}");
    });
}

// ---------------------------------------------------------------------------
// 8a. Busy guards: pending action task / running agent refuse synchronously.

#[gpui::test]
fn busy_guards_refuse_resolution_without_writing(cx: &mut gpui::TestAppContext) {
    if !git_available() {
        println!("skip: git");
        return;
    }
    init(cx);
    let fixture = two_file_git_fixture("busy-guard");
    let (view, mut cx) = conflict_window(cx, fixture.root.clone());
    draw(&mut cx);
    select_f_git(&mut cx, &view);
    let before = fixture.read("f.txt");
    assert!(!before.is_empty());

    // Pending action task: take must refuse (notice/error), file untouched.
    view.update(cx, |view, cx| {
        view.action_task = Some(cx.spawn(async move |_this, cx| {
            cx.background_executor().timer(Duration::from_secs(60)).await;
        }));
        view.conflict_view.error = None;
        view.conflict_view.notice = None;
        view.take_conflict_side(0, cx);
    });
    let (task_msg, task_selected) = view.read_with(cx, |view: &AppView, _| {
        (
            view.conflict_view.error.is_some() || view.conflict_view.notice.is_some(),
            view.conflict_view.selected.as_deref() == Some("f.txt"),
        )
    });
    view.update(cx, |view, _| view.action_task = None);
    assert_eq!(fixture.read("f.txt"), before, "busy (action_task) take must not write the file");
    assert!(!git_unmerged(fixture.path(), "f.txt").is_empty(), "still conflicted under busy guard");
    assert!(task_selected, "busy take must keep the selection");
    assert!(task_msg, "busy take must set a conflict notice/error explaining the refusal");

    // Running agent: mark must refuse the same way.
    view.update(cx, |view, cx| {
        view.agent_status = Some(AgentStatus::Running);
        view.conflict_view.error = None;
        view.conflict_view.notice = None;
        view.mark_conflict_resolved(cx);
    });
    let (agent_msg, agent_selected) = view.read_with(cx, |view: &AppView, _| {
        (
            view.conflict_view.error.is_some() || view.conflict_view.notice.is_some(),
            view.conflict_view.selected.as_deref() == Some("f.txt"),
        )
    });
    view.update(cx, |view, _| view.agent_status = None);
    assert_eq!(fixture.read("f.txt"), before, "busy (agent running) mark must not touch the file");
    assert!(!git_unmerged(fixture.path(), "f.txt").is_empty(), "still conflicted under agent guard");
    assert!(agent_selected, "busy mark must keep the selection");
    assert!(agent_msg, "busy mark must set a conflict notice/error explaining the refusal");
}

// ---------------------------------------------------------------------------
// 8b. No selection / no model: message set, no panic, no write.

#[gpui::test]
fn no_selection_resolution_sets_message_without_writing(cx: &mut gpui::TestAppContext) {
    if !git_available() {
        println!("skip: git");
        return;
    }
    init(cx);
    let fixture = two_file_git_fixture("no-selection");
    let (view, mut cx) = conflict_window(cx, fixture.root.clone());
    draw(&mut cx);
    let before = fixture.read("f.txt");

    view.update(cx, |view, cx| {
        view.toggle_conflicts(cx);
        // Deliberately no select_conflict: selected is None.
        view.conflict_view.error = None;
        view.conflict_view.notice = None;
        view.take_conflict_side(0, cx);
    });
    let after_take = view.read_with(cx, |view: &AppView, _| {
        view.conflict_view.error.is_some() || view.conflict_view.notice.is_some()
    });
    view.update(cx, |view, cx| {
        view.conflict_view.error = None;
        view.conflict_view.notice = None;
        view.mark_conflict_resolved(cx);
    });
    let after_mark = view.read_with(cx, |view: &AppView, _| {
        view.conflict_view.error.is_some() || view.conflict_view.notice.is_some()
    });
    view.update(cx, |view, cx| {
        view.conflict_view.error = None;
        view.conflict_view.notice = None;
        view.resolve_conflict_with_bytes(Some(b"nope\n".to_vec()), cx);
    });
    let after_bytes = view.read_with(cx, |view: &AppView, _| {
        view.conflict_view.error.is_some() || view.conflict_view.notice.is_some()
    });
    assert!(after_take, "take with no selection must set a conflict error/notice");
    assert!(after_mark, "mark with no selection must set a conflict error/notice");
    assert!(after_bytes, "resolve_with_bytes with no selection must set a conflict error/notice");
    assert_eq!(fixture.read("f.txt"), before, "no-selection resolution must not write");
    assert!(!git_unmerged(fixture.path(), "f.txt").is_empty(), "still conflicted");
}

#[gpui::test]
fn none_backend_resolution_sets_message_without_writing(cx: &mut gpui::TestAppContext) {
    init(cx);
    let root = unique_root("none-backend");
    fs::write(root.join("f.txt"), "keep me\n").expect("write keep file");
    let (view, mut cx) = conflict_window(cx, root.clone());
    draw(&mut cx);
    view.update(cx, |view, cx| {
        view.toggle_conflicts(cx);
        view.select_conflict("f.txt", cx);
        view.conflict_view.error = None;
        view.conflict_view.notice = None;
        view.take_conflict_side(0, cx);
    });
    let after_take = view.read_with(cx, |view: &AppView, _| {
        (view.model.is_none(), view.conflict_view.error.is_some() || view.conflict_view.notice.is_some())
    });
    view.update(cx, |view, cx| {
        view.conflict_view.error = None;
        view.conflict_view.notice = None;
        view.mark_conflict_resolved(cx);
    });
    let after_mark = view.read_with(cx, |view: &AppView, _| {
        view.conflict_view.error.is_some() || view.conflict_view.notice.is_some()
    });
    view.update(cx, |view, cx| {
        view.conflict_view.error = None;
        view.conflict_view.notice = None;
        view.resolve_conflict_with_bytes(Some(b"nope\n".to_vec()), cx);
    });
    let after_bytes = view.read_with(cx, |view: &AppView, _| {
        view.conflict_view.error.is_some() || view.conflict_view.notice.is_some()
    });
    assert!(after_take.0, "fixture dir must have no model/backend");
    assert!(after_take.1, "take with Backend::None must set a conflict error/notice");
    assert!(after_mark, "mark with Backend::None must set a conflict error/notice");
    assert!(after_bytes, "resolve_with_bytes with Backend::None must set a conflict error/notice");
    assert_eq!(
        fs::read(root.join("f.txt")).expect("keep file"),
        b"keep me\n",
        "Backend::None resolution must not write"
    );
    let _ = fs::remove_dir_all(&root);
}

// ---------------------------------------------------------------------------
// 9. Workspace rendering: buttons present, notice/error visible.
//    (Method/busy-guard source pins are in the plain tests below.)

#[gpui::test]
fn workspace_renders_resolution_buttons_and_messages(cx: &mut gpui::TestAppContext) {
    if !git_available() {
        println!("skip: git");
        return;
    }
    init(cx);
    let fixture = two_file_git_fixture("ws-render");
    let (view, mut cx) = conflict_window(cx, fixture.root.clone());
    draw(&mut cx);
    select_f_git(&mut cx, &view);

    let paths = rendered_paths(&mut cx);
    assert!(
        has_take_side(&paths, 0),
        "side 0 must have a take button: {paths:?}"
    );
    assert!(
        has_take_side(&paths, 1),
        "side 1 must have a take button: {paths:?}"
    );
    assert!(
        paths.iter().any(|p| p.contains("conflict-mark-resolved")),
        "selected conflict must show mark resolved: {paths:?}"
    );
    // Side labels/state remain visible alongside the buttons.
    view.read_with(cx, |view: &AppView, _| {
        let doc = view.conflict_view.document.as_ref().expect("document loaded");
        assert_eq!(doc.sides.len(), 2);
        assert!(doc.sides[0].label.contains("stage 2"), "side labels stay: {:?}", doc.sides);
    });

    // Notice and error render in the workspace.
    view.update(cx, |view, cx| {
        view.conflict_view.notice = Some("heads up".to_string());
        view.conflict_view.error = Some("something refused".to_string());
        cx.notify();
    });
    draw(&mut cx);
    let paths = rendered_paths(&mut cx);
    assert!(
        paths.iter().any(|p| p.contains("conflict-workspace-notice")),
        "workspace must render the notice: {paths:?}"
    );
    assert!(
        paths.iter().any(|p| p.contains("conflict-workspace-error")),
        "workspace must render the error: {paths:?}"
    );
    assert!(
        paths.iter().any(|p| p.contains("conflict-list-notice")),
        "list must render the notice: {paths:?}"
    );
}

// ---------------------------------------------------------------------------
// Source pins: management methods delegate to the native API (possibly via
// one shared helper), busy-guard before any VCS call, always notify; the
// workspace wires take/mark buttons disabled under the same guard.

fn source_of(name: &str) -> String {
    fs::read_to_string(format!("{}/src/{name}", env!("CARGO_MANIFEST_DIR")))
        .unwrap_or_else(|error| panic!("read src/{name}: {error}"))
}

/// Body text of the first `fn <signature>` in `source`, up to the next
/// sibling function at the same indent. Used to pin method bodies without
/// depending on where green chooses to place them.
fn fn_body(source: &str, signature: &str) -> String {
    let marker = format!("fn {signature}");
    let start = source
        .find(&marker)
        .unwrap_or_else(|| panic!("missing {marker:?}"));
    let rest = &source[start..];
    let mut end = rest.len();
    for next in ["\n    pub(crate) fn ", "\n    fn ", "\n    pub fn "] {
        if let Some(pos) = rest[marker.len()..].find(next) {
            end = end.min(marker.len() + pos);
        }
    }
    rest[..end].to_string()
}

/// The three management method bodies plus (one level) the bodies of any
/// view.rs helper they call, so a shared-helper implementation still pins.
fn management_bodies(view_src: &str) -> String {
    let mut bodies = String::new();
    for sig in [
        "take_conflict_side(",
        "mark_conflict_resolved(",
        "resolve_conflict_with_bytes(",
    ] {
        bodies.push_str(&fn_body(view_src, sig));
        bodies.push('\n');
    }
    let tokens: Vec<String> = bodies
        .split(|c: char| !(c.is_alphanumeric() || c == '_'))
        .filter(|t| t.len() > 3)
        .map(str::to_string)
        .collect();
    for token in tokens {
        let helper = format!("fn {token}(");
        if view_src.contains(&helper)
            && !token.starts_with("take_conflict")
            && !token.starts_with("mark_conflict")
            && !token.starts_with("resolve_conflict")
        {
            bodies.push_str(&fn_body(view_src, &format!("{token}(")));
            bodies.push('\n');
        }
    }
    bodies
}

#[test]
fn management_methods_source_pin_native_calls_busy_guard_and_notify() {
    let view_src = source_of("view.rs");
    let bodies = management_bodies(&view_src);

    for needle in [
        "conflicts::take_side",
        "conflicts::mark_resolved",
        "conflicts::resolve_with_bytes",
    ] {
        assert!(
            bodies.contains(needle),
            "management methods (or their shared helper) must call {needle}: bodies missing it"
        );
    }
    assert!(
        bodies.contains("action_task"),
        "resolution must check action_task (busy guard) before any VCS call"
    );
    assert!(
        bodies.contains("agent_is_running"),
        "resolution must check agent_is_running (busy guard) before any VCS call"
    );
    let notifies = bodies.matches("cx.notify()").count();
    assert!(
        notifies >= 3,
        "all three management methods must cx.notify() (found {notifies} in method bodies)"
    );
}

#[test]
fn workspace_source_wires_take_and_mark_buttons_with_busy_disable() {
    let conflict_src = source_of("conflict_view.rs");
    let lower = conflict_src.to_lowercase();

    for needle in [
        "take side",
        "mark resolved",
        "conflict-take-side",
        "conflict-mark-resolved",
        "take_conflict_side",
        "mark_conflict_resolved",
        "conflict-workspace-notice",
        "conflict-workspace-error",
        "conflict-list-notice",
    ] {
        assert!(
            conflict_src.contains(needle) || lower.contains(needle),
            "conflict_view.rs must contain {needle:?} for the resolution workspace UI"
        );
    }

    // The take buttons live in the per-side rendering (doc.sides loop).
    let sides_at = conflict_src
        .find("doc.sides")
        .expect("workspace must iterate doc.sides");
    let after_sides = &conflict_src[sides_at..];
    assert!(
        after_sides.contains("conflict-take-side"),
        "a take-side button must be rendered for each side in doc.sides"
    );
    assert!(
        after_sides.contains("take_conflict_side"),
        "the per-side button must call take_conflict_side"
    );

    // Resolution buttons are disabled/guarded while busy.
    let workspace = fn_body(&conflict_src, "render_conflict_workspace(");
    assert!(
        workspace.contains("action_task"),
        "workspace must check action_task to disable resolution buttons while busy"
    );
    assert!(
        workspace.contains("agent_is_running"),
        "workspace must check agent_is_running to disable resolution buttons while busy"
    );
    assert!(
        workspace.contains("disabled"),
        "resolution buttons must be disabled while busy"
    );
}

// ---------------------------------------------------------------------------
// Judge probes: reload races around a sync-resolved path.

#[gpui::test]
fn judge_stale_model_reconcile_preserves_resolved_notice(cx: &mut gpui::TestAppContext) {
    if !git_available() {
        println!("skip: git");
        return;
    }
    init(cx);
    let fixture = two_file_git_fixture("judge-stale-reconcile");
    let (view, mut cx) = conflict_window(cx, fixture.root.clone());
    draw(&mut cx);
    select_f_git(&mut cx, &view);
    let stale_model = view.read_with(cx, |view: &AppView, _| {
        view.model.clone().expect("model loaded before resolution")
    });
    assert!(
        conflict_view::rows(&stale_model).iter().any(|row| row.path == "f.txt"),
        "precondition: stale model still lists f.txt"
    );

    view.update(cx, |view, cx| view.take_conflict_side(0, cx));
    assert_eq!(fixture.read("f.txt"), b"main-f\n");

    // Simulate a reload landing with the pre-resolution model (a load that
    // started before the sync write): the path is still listed, so
    // reconcile reloads the document from disk. It must not wipe the
    // resolved notice the outcome handling just set.
    view.update(cx, |view, _cx| {
        view.reconcile_conflicts_after_load(&stale_model);
    });
    view.read_with(cx, |view: &AppView, _| {
        let notice = view
            .conflict_view
            .notice
            .as_deref()
            .expect("stale-model reconcile must preserve the resolved notice");
        assert!(notice.contains("resolved") && notice.contains("f.txt"), "notice: {notice:?}");
        assert_eq!(view.conflict_view.error, None, "stale reconcile must not surface an error");
        let doc = view.conflict_view.document.as_ref().expect("document reloads from disk");
        assert_eq!(doc.raw.as_deref(), Some("main-f\n"), "reloaded doc reflects the resolved file: {:?}", doc.raw);
    });

    // The real reload then finishes the lifecycle.
    settle(&mut cx);
    view.read_with(cx, |view: &AppView, _| {
        assert_eq!(view.conflict_view.selected, None);
        assert_eq!(view.conflict_view.document, None);
        assert_eq!(view.conflict_view.error, None);
        let notice = view.conflict_view.notice.as_deref().expect("resolved notice survives");
        assert!(notice.contains("resolved") && notice.contains("f.txt"), "notice: {notice:?}");
    });
}

#[gpui::test]
fn judge_rapid_second_take_before_reload_refuses_without_overwriting(cx: &mut gpui::TestAppContext) {
    if !git_available() {
        println!("skip: git");
        return;
    }
    init(cx);
    let fixture = two_file_git_fixture("judge-rapid-second");
    let (view, mut cx) = conflict_window(cx, fixture.root.clone());
    draw(&mut cx);
    select_f_git(&mut cx, &view);

    // First take resolves synchronously; the async reload has not landed,
    // so the selection still names f.txt. A rapid second take (double
    // click) must refuse safely instead of writing the other side over
    // the clean file.
    view.update(cx, |view, cx| view.take_conflict_side(0, cx));
    assert_eq!(fixture.read("f.txt"), b"main-f\n");
    view.update(cx, |view, cx| view.take_conflict_side(1, cx));
    assert_eq!(
        fixture.read("f.txt"),
        b"main-f\n",
        "second take on the now-clean path must not overwrite the resolved bytes"
    );
    assert_eq!(git_unmerged(fixture.path(), "f.txt"), "", "path stays resolved");

    settle(&mut cx);
    view.read_with(cx, |view: &AppView, _| {
        assert_eq!(view.conflict_view.selected, None, "selection clears once the reload lands");
        assert_eq!(view.conflict_view.error, None, "transient refusal must not outlive the reload");
        let notice = view.conflict_view.notice.as_deref().expect("resolved notice after settle");
        assert!(notice.contains("resolved") && notice.contains("f.txt"), "notice: {notice:?}");
        assert_eq!(conflict_paths(view), vec!["g.txt".to_string()]);
    });
}

#[gpui::test]
fn judge_failed_reload_after_resolution_preserves_notice_until_next_load(cx: &mut gpui::TestAppContext) {
    if !git_available() {
        println!("skip: git");
        return;
    }
    init(cx);
    let fixture = two_file_git_fixture("judge-reload-fails");
    let (view, mut cx) = conflict_window(cx, fixture.root.clone());
    draw(&mut cx);
    select_f_git(&mut cx, &view);

    view.update(cx, |view, cx| view.take_conflict_side(0, cx));
    assert_eq!(fixture.read("f.txt"), b"main-f\n");

    // Make the pending model reload fail by hiding the store's nodes.
    let nodes = fixture.path().join(".deccy/nodes");
    let hidden = fixture.path().join(".deccy/nodes-hidden-by-judge");
    fs::rename(&nodes, &hidden).expect("hide nodes dir");
    settle(&mut cx);
    view.read_with(cx, |view: &AppView, _| {
        let notice = view
            .conflict_view
            .notice
            .as_deref()
            .expect("failed reload must not wipe the resolved notice");
        assert!(notice.contains("resolved") && notice.contains("f.txt"), "notice: {notice:?}");
    });

    // Restoring the store and reloading finishes the lifecycle.
    fs::rename(&hidden, &nodes).expect("restore nodes dir");
    view.update(cx, |view, cx| view.reload(cx));
    settle(&mut cx);
    view.read_with(cx, |view: &AppView, _| {
        assert_eq!(view.conflict_view.selected, None, "selection clears after the recovering reload");
        assert_eq!(view.conflict_view.error, None);
        let notice = view.conflict_view.notice.as_deref().expect("resolved notice survives recovery");
        assert!(notice.contains("resolved") && notice.contains("f.txt"), "notice: {notice:?}");
        assert_eq!(conflict_paths(view), vec!["g.txt".to_string()]);
    });
}
