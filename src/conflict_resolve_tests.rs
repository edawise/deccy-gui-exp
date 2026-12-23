//! Stage 2 (red) tests: reading native conflict content and resolution
//! management for git and jj.
//!
//! Pins the contract in `crate::conflicts`: `load`, `take_side`,
//! `resolve_with_bytes`, `mark_resolved`, `MAX_CONFLICT_BYTES`,
//! `ConflictDocument`/`ConflictSide`/`SideState`/`ConflictRegion`/
//! `ConflictContentKind`/`ResolveOutcome`/`ResolveFailure`. Real temporary
//! git/jj repositories throughout. Expected to fail against the skeleton.

use std::env;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

use deccy::vcs::Backend;

use crate::conflicts::{
    self, ConflictContentKind, ConflictRegion, ResolveOutcome, SideState, MAX_CONFLICT_BYTES,
};

static NEXT_DIR: AtomicUsize = AtomicUsize::new(0);

fn path_var() -> OsString {
    env::var_os("PATH").unwrap_or_default()
}

struct TempDir {
    root: PathBuf,
}

impl TempDir {
    fn new(name: &str) -> TempDir {
        let unique = format!(
            "deccy-gui-resolve-{name}-{}-{}",
            std::process::id(),
            NEXT_DIR.fetch_add(1, Ordering::Relaxed)
        );
        let root = env::temp_dir().join(unique);
        if root.exists() {
            fs::remove_dir_all(&root).expect("remove stale temp dir");
        }
        fs::create_dir_all(&root).expect("create temp dir");
        TempDir { root }
    }
    fn path(&self) -> &Path {
        &self.root
    }
    fn write(&self, relative: &str, text: &str) {
        self.write_bytes(relative, text.as_bytes());
    }
    fn write_bytes(&self, relative: &str, bytes: &[u8]) {
        let full = self.root.join(relative);
        if let Some(parent) = full.parent() {
            fs::create_dir_all(parent).expect("create parent dir");
        }
        fs::write(&full, bytes).expect("write fixture file");
    }
    fn read(&self, relative: &str) -> Vec<u8> {
        fs::read(self.root.join(relative)).expect("read fixture file")
    }
}

impl Drop for TempDir {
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

/// Snapshot the jj working copy (a command *without* `--ignore-working-copy`),
/// then list conflicts read-only. Returns the `resolve --list` stdout, or ""
/// when jj reports there are none.
fn jj_snapshot_resolve_list(root: &Path) -> String {
    jj(root, &["status"]);
    let out = jj_output(
        root,
        &["resolve", "--list", "-r", "@", "--ignore-working-copy"],
    );
    if out.status.success() {
        String::from_utf8_lossy(&out.stdout).to_string()
    } else {
        let stderr = String::from_utf8_lossy(&out.stderr).to_string();
        assert!(
            stderr.contains("No conflicts found"),
            "jj resolve --list failed: {stderr}"
        );
        String::new()
    }
}
fn jj_clean(root: &Path, path: &str) -> bool {
    !jj_snapshot_resolve_list(root)
        .lines()
        .any(|l| l.split_whitespace().next() == Some(path))
}

/// Real git merge conflict on f.txt with the given whole-file contents.
fn make_git_conflict(temp: &TempDir, base: &str, ours: &str, theirs: &str) {
    make_git_conflict_bytes(temp, base.as_bytes(), ours.as_bytes(), theirs.as_bytes());
}
fn make_git_conflict_bytes(temp: &TempDir, base: &[u8], ours: &[u8], theirs: &[u8]) {
    git(temp.path(), &["init", "--initial-branch=main", "."]);
    temp.write_bytes("f.txt", base);
    git(temp.path(), &["add", "-A"]);
    git(temp.path(), &["commit", "-m", "base"]);
    git(temp.path(), &["checkout", "-b", "side"]);
    temp.write_bytes("f.txt", theirs);
    git(temp.path(), &["add", "-A"]);
    git(temp.path(), &["commit", "-m", "side"]);
    git(temp.path(), &["checkout", "main"]);
    temp.write_bytes("f.txt", ours);
    git(temp.path(), &["add", "-A"]);
    git(temp.path(), &["commit", "-m", "main"]);
    assert!(
        !git_may_fail(temp.path(), &["merge", "side"]),
        "fixture merge must conflict"
    );
}

/// modify/delete: main (ours) deletes f.txt, side modifies it.
/// Stages: 1=base, 3=theirs present; stage 2 absent. Worktree holds theirs.
fn make_git_modify_delete(temp: &TempDir) {
    git(temp.path(), &["init", "--initial-branch=main", "."]);
    temp.write("f.txt", "base\n");
    git(temp.path(), &["add", "-A"]);
    git(temp.path(), &["commit", "-m", "base"]);
    git(temp.path(), &["checkout", "-b", "side"]);
    temp.write("f.txt", "side\n");
    git(temp.path(), &["add", "-A"]);
    git(temp.path(), &["commit", "-m", "side"]);
    git(temp.path(), &["checkout", "main"]);
    fs::remove_file(temp.path().join("f.txt")).expect("delete f.txt on main");
    git(temp.path(), &["add", "-A"]);
    git(temp.path(), &["commit", "-m", "delete"]);
    assert!(
        !git_may_fail(temp.path(), &["merge", "side"]),
        "fixture merge must conflict"
    );
    let unmerged = git(temp.path(), &["ls-files", "-u", "--", "f.txt"]);
    assert!(
        unmerged.contains("\t1\t") || unmerged.contains(" 1\t"),
        "stage1: {unmerged}"
    );
    assert!(
        !unmerged.contains(" 2\t"),
        "no stage2 (ours deleted): {unmerged}"
    );
    assert!(unmerged.contains(" 3\t"), "stage3 present: {unmerged}");
}

/// Real jj conflict: diverge `sides` children of a "base" commit, each
/// rewriting f.txt; merge them into @. Side i content is "<label>\n".
fn make_jj_conflict(temp: &TempDir, sides: usize) {
    assert!((2..=3).contains(&sides));
    jj(temp.path(), &["git", "init", "."]);
    temp.write("f.txt", "base\n");
    jj(temp.path(), &["describe", "-m", "base"]);
    let labels: Vec<&str> = ["A", "B", "C"][..sides].to_vec();
    for (i, label) in labels.iter().enumerate() {
        if i == 0 {
            jj(temp.path(), &["new", "-m", label]);
        } else {
            jj(temp.path(), &["new", "@-", "-m", label]);
        }
        temp.write("f.txt", &format!("{label}\n"));
        jj(
            temp.path(),
            &[
                "bookmark",
                "create",
                &format!("side-{}", label.to_lowercase()),
                "-r",
                "@",
            ],
        );
    }
    let mut args: Vec<&str> = vec!["new"];
    let bookmarks: Vec<String> = labels
        .iter()
        .map(|l| format!("side-{}", l.to_lowercase()))
        .collect();
    args.extend(bookmarks.iter().map(String::as_str));
    args.extend(["-m", "merge"]);
    jj(temp.path(), &args);
    let listed = jj_output(
        temp.path(),
        &["resolve", "--list", "-r", "@", "--ignore-working-copy"],
    );
    assert!(
        String::from_utf8_lossy(&listed.stdout).contains("-sided conflict"),
        "jj fixture must be conflicted"
    );
}

fn jj_commit_id(root: &Path, rev: &str) -> String {
    jj(
        root,
        &[
            "log",
            "-r",
            rev,
            "--no-graph",
            "-T",
            "commit_id",
            "--ignore-working-copy",
        ],
    )
    .trim()
    .to_string()
}

fn git_unmerged_for(temp: &TempDir, path: &str) -> String {
    git(temp.path(), &["ls-files", "-u", "--", path])
}
fn git_stage_oid(temp: &TempDir, path: &str, stage: &str) -> String {
    let out = git(temp.path(), &["ls-files", "-u", "--", path]);
    for line in out.lines() {
        let mut fields = line.split_whitespace();
        let _mode = fields.next();
        let oid = fields.next().unwrap_or("");
        let st = fields.next().unwrap_or("");
        if st == stage {
            return oid.to_string();
        }
    }
    panic!("no stage {stage} for {path} in {out:?}");
}
fn is_hex(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_ascii_hexdigit())
}
fn load_ok(temp: &TempDir, backend: Backend, path: &str) -> conflicts::ConflictDocument {
    conflicts::load(temp.path(), backend, path_var().as_os_str(), path)
        .unwrap_or_else(|r| panic!("load {path} must succeed: {r}"))
}
fn present_bytes(side: &conflicts::ConflictSide) -> Vec<u8> {
    match &side.state {
        SideState::Present(bytes) => bytes.clone(),
        SideState::Absent => panic!("expected Present side, got Absent for {:?}", side.label),
    }
}

// ---------------------------------------------------------------- git load

#[test]
fn git_load_text_conflict_exposes_stages_base_and_raw() {
    if !git_available() {
        println!("skip: git");
        return;
    }
    let temp = TempDir::new("git-load-text");
    make_git_conflict(&temp, "base\n", "main\n", "side\n");

    let doc = load_ok(&temp, Backend::Git, "f.txt");
    assert_eq!(doc.path, "f.txt");
    assert_eq!(doc.backend, Backend::Git);
    assert_eq!(doc.kind, ConflictContentKind::Text);
    assert_eq!(
        doc.sides.len(),
        2,
        "git always exposes stage2+stage3: {doc:?}"
    );
    assert_eq!(doc.sides[0].label, "stage 2 (ours)");
    assert_eq!(doc.sides[1].label, "stage 3 (theirs)");
    for (side, stage) in [(&doc.sides[0], "2"), (&doc.sides[1], "3")] {
        let id = side.id.as_deref().expect("git side id present");
        assert_eq!(id.len(), 40, "blob oid is 40 hex: {id}");
        assert!(is_hex(id), "blob oid hex: {id}");
        assert_eq!(
            id,
            git_stage_oid(&temp, "f.txt", stage),
            "id must be the stage {stage} blob oid"
        );
    }
    assert_eq!(present_bytes(&doc.sides[0]), b"main\n");
    assert_eq!(present_bytes(&doc.sides[1]), b"side\n");
    let base = doc.base.as_ref().expect("stage1 base exists");
    assert_eq!(base.label, "stage 1 (base)");
    assert_eq!(present_bytes(base), b"base\n");
    assert_eq!(
        base.id.as_deref(),
        Some(git_stage_oid(&temp, "f.txt", "1").as_str())
    );
    let raw = doc.raw.as_deref().expect("raw working-tree text");
    assert!(raw.contains("<<<<<<<"), "raw carries markers: {raw:?}");
    assert!(
        raw.contains("main") && raw.contains("side"),
        "raw carries both sides: {raw:?}"
    );
}

#[test]
fn git_load_modify_delete_absent_side_and_take_absent_removes_and_resolves() {
    if !git_available() {
        println!("skip: git");
        return;
    }
    let temp = TempDir::new("git-moddel-load");
    make_git_modify_delete(&temp);

    let doc = load_ok(&temp, Backend::Git, "f.txt");
    assert_eq!(doc.sides.len(), 2);
    assert_eq!(doc.sides[0].label, "stage 2 (ours)");
    assert_eq!(
        doc.sides[0].state,
        SideState::Absent,
        "ours deleted the file"
    );
    assert_eq!(doc.sides[0].id, None, "absent side has no blob");
    assert_eq!(present_bytes(&doc.sides[1]), b"side\n");
    assert_eq!(present_bytes(doc.base.as_ref().expect("base")), b"base\n");
    // Working file is present (git leaves the modified version), so raw may be
    // its text; it must not claim the file is absent from disk.
    if let Some(raw) = &doc.raw {
        assert!(raw.contains("side"), "present worktree raw: {raw:?}");
    }

    let outcome = conflicts::take_side(
        temp.path(),
        Backend::Git,
        path_var().as_os_str(),
        "f.txt",
        0,
    )
    .unwrap_or_else(|f| panic!("take absent side must resolve: {f:?}"));
    assert_eq!(outcome, ResolveOutcome::Resolved);
    assert!(
        !temp.path().join("f.txt").exists(),
        "choosing the absent side removes the file"
    );
    assert_eq!(
        git_unmerged_for(&temp, "f.txt"),
        "",
        "index must no longer be unmerged"
    );
}

#[test]
fn git_modify_delete_take_present_side_writes_and_resolves() {
    if !git_available() {
        println!("skip: git");
        return;
    }
    let temp = TempDir::new("git-moddel-take-present");
    make_git_modify_delete(&temp);

    let outcome = conflicts::take_side(
        temp.path(),
        Backend::Git,
        path_var().as_os_str(),
        "f.txt",
        1,
    )
    .unwrap_or_else(|f| panic!("take present side must resolve: {f:?}"));
    assert_eq!(outcome, ResolveOutcome::Resolved);
    assert_eq!(temp.read("f.txt"), b"side\n");
    assert_eq!(git_unmerged_for(&temp, "f.txt"), "");
    // Staged content is the taken side.
    assert_eq!(git(temp.path(), &["show", ":f.txt"]), "side\n");
}

#[test]
fn git_load_binary_conflict_and_take_side_resolves_binary() {
    if !git_available() {
        println!("skip: git");
        return;
    }
    let temp = TempDir::new("git-binary");
    make_git_conflict_bytes(&temp, b"base\x00x\n", b"main\x00x\n", b"side\x00x\n");

    let doc = load_ok(&temp, Backend::Git, "f.txt");
    assert_eq!(doc.kind, ConflictContentKind::Binary);
    assert_eq!(doc.raw, None, "binary has no raw text");
    assert!(
        doc.regions.is_empty(),
        "binary yields no regions: {:?}",
        doc.regions
    );
    assert_eq!(doc.sides.len(), 2);
    assert_eq!(present_bytes(&doc.sides[0]), b"main\x00x\n");
    assert_eq!(present_bytes(&doc.sides[1]), b"side\x00x\n");

    let outcome = conflicts::take_side(
        temp.path(),
        Backend::Git,
        path_var().as_os_str(),
        "f.txt",
        1,
    )
    .unwrap_or_else(|f| panic!("binary take_side must resolve: {f:?}"));
    assert_eq!(outcome, ResolveOutcome::Resolved);
    assert_eq!(temp.read("f.txt"), b"side\x00x\n");
    assert_eq!(git_unmerged_for(&temp, "f.txt"), "");
}

#[test]
fn git_load_too_large_conflict_is_too_large_with_no_raw() {
    if !git_available() {
        println!("skip: git");
        return;
    }
    let temp = TempDir::new("git-too-large");
    let big = |c: char| format!("{}\n", c.to_string().repeat(MAX_CONFLICT_BYTES + 1));
    make_git_conflict(&temp, &big('b'), &big('m'), &big('s'));

    let doc = load_ok(&temp, Backend::Git, "f.txt");
    assert_eq!(doc.kind, ConflictContentKind::TooLarge);
    assert_eq!(doc.raw, None);
    assert_eq!(doc.sides.len(), 2, "sides are still enumerated: {doc:?}");
}

// ---------------------------------------------------------------- git regions

#[test]
fn git_load_parses_merge_style_markers_without_base() {
    if !git_available() {
        println!("skip: git");
        return;
    }
    let temp = TempDir::new("git-regions-merge");
    make_git_conflict(&temp, "base\n", "main\n", "side\n");

    let doc = load_ok(&temp, Backend::Git, "f.txt");
    assert_eq!(
        doc.regions.len(),
        1,
        "one safely parsed region: {:?}",
        doc.regions
    );
    assert_eq!(
        doc.regions[0].sides,
        vec!["main\n".to_string(), "side\n".to_string()]
    );
    assert_eq!(doc.regions[0].base, None, "merge style has no base block");
}

#[test]
fn git_load_parses_diff3_markers_with_base() {
    if !git_available() {
        println!("skip: git");
        return;
    }
    let temp = TempDir::new("git-regions-diff3");
    git(temp.path(), &["init", "--initial-branch=main", "."]);
    temp.write("f.txt", "base\n");
    git(temp.path(), &["add", "-A"]);
    git(temp.path(), &["commit", "-m", "base"]);
    git(temp.path(), &["checkout", "-b", "side"]);
    temp.write("f.txt", "side\n");
    git(temp.path(), &["add", "-A"]);
    git(temp.path(), &["commit", "-m", "side"]);
    git(temp.path(), &["checkout", "main"]);
    temp.write("f.txt", "main\n");
    git(temp.path(), &["add", "-A"]);
    git(temp.path(), &["commit", "-m", "main"]);
    assert!(!git_may_fail(
        temp.path(),
        &["-c", "merge.conflictStyle=diff3", "merge", "side"]
    ));
    let on_disk = fs::read_to_string(temp.path().join("f.txt")).expect("conflicted file");
    assert!(
        on_disk.contains("|||||||"),
        "fixture must be diff3: {on_disk:?}"
    );

    let doc = load_ok(&temp, Backend::Git, "f.txt");
    assert_eq!(doc.regions.len(), 1, "regions: {:?}", doc.regions);
    assert_eq!(
        doc.regions[0].sides,
        vec!["main\n".to_string(), "side\n".to_string()]
    );
    assert_eq!(doc.regions[0].base, Some("base\n".to_string()));
}

#[test]
fn git_load_malformed_markers_yield_no_regions_but_keep_raw() {
    if !git_available() {
        println!("skip: git");
        return;
    }
    let temp = TempDir::new("git-regions-malformed");
    make_git_conflict(&temp, "base\n", "main\n", "side\n");
    // Unterminated marker block: must not panic, regions fall back to empty.
    let malformed = "<<<<<<< HEAD\nmain\n=======\nside\n";
    temp.write("f.txt", malformed);

    let doc = load_ok(&temp, Backend::Git, "f.txt");
    assert_eq!(doc.kind, ConflictContentKind::Text);
    assert_eq!(doc.raw.as_deref(), Some(malformed));
    assert!(
        doc.regions.is_empty(),
        "malformed markers yield no regions: {:?}",
        doc.regions
    );
    assert_eq!(
        doc.sides.len(),
        2,
        "stage sides come from the index, not the markers"
    );
}

// ---------------------------------------------------------------- git resolve

#[test]
fn git_take_side_ours_and_theirs_each_resolve() {
    if !git_available() {
        println!("skip: git");
        return;
    }
    for (index, expected) in [(0usize, "main\n"), (1usize, "side\n")] {
        let temp = TempDir::new(&format!("git-take-side-{index}"));
        make_git_conflict(&temp, "base\n", "main\n", "side\n");
        let outcome = conflicts::take_side(
            temp.path(),
            Backend::Git,
            path_var().as_os_str(),
            "f.txt",
            index,
        )
        .unwrap_or_else(|f| panic!("take_side {index} must resolve: {f:?}"));
        assert_eq!(outcome, ResolveOutcome::Resolved);
        assert_eq!(
            temp.read("f.txt"),
            expected.as_bytes(),
            "side {index} bytes on disk"
        );
        assert_eq!(
            git(temp.path(), &["show", ":f.txt"]),
            expected,
            "side {index} staged"
        );
        assert_eq!(
            git_unmerged_for(&temp, "f.txt"),
            "",
            "index clear after take_side {index}"
        );
    }
}

#[test]
fn git_resolve_with_bytes_merged_and_none_delete_both_stage() {
    if !git_available() {
        println!("skip: git");
        return;
    }
    // Merged bytes.
    let temp = TempDir::new("git-resolve-bytes");
    make_git_conflict(&temp, "base\n", "main\n", "side\n");
    let outcome = conflicts::resolve_with_bytes(
        temp.path(),
        Backend::Git,
        path_var().as_os_str(),
        "f.txt",
        Some(b"merged\n"),
    )
    .unwrap_or_else(|f| panic!("resolve_with_bytes(Some) must resolve: {f:?}"));
    assert_eq!(outcome, ResolveOutcome::Resolved);
    assert_eq!(temp.read("f.txt"), b"merged\n");
    assert_eq!(git(temp.path(), &["show", ":f.txt"]), "merged\n");
    assert_eq!(git_unmerged_for(&temp, "f.txt"), "");

    // None = delete.
    let temp2 = TempDir::new("git-resolve-none");
    make_git_conflict(&temp2, "base\n", "main\n", "side\n");
    let outcome = conflicts::resolve_with_bytes(
        temp2.path(),
        Backend::Git,
        path_var().as_os_str(),
        "f.txt",
        None,
    )
    .unwrap_or_else(|f| panic!("resolve_with_bytes(None) must resolve: {f:?}"));
    assert_eq!(outcome, ResolveOutcome::Resolved);
    assert!(
        !temp2.path().join("f.txt").exists(),
        "None deletes the working file"
    );
    assert_eq!(git_unmerged_for(&temp2, "f.txt"), "");
    assert_eq!(
        git(temp2.path(), &["ls-files", "--", "f.txt"]),
        "",
        "deleted file unstaged from index"
    );
}

#[test]
fn git_mark_resolved_stages_manually_cleaned_file() {
    if !git_available() {
        println!("skip: git");
        return;
    }
    let temp = TempDir::new("git-mark-resolved");
    make_git_conflict(&temp, "base\n", "main\n", "side\n");
    temp.write("f.txt", "hand fixed\n");

    let outcome =
        conflicts::mark_resolved(temp.path(), Backend::Git, path_var().as_os_str(), "f.txt")
            .unwrap_or_else(|f| panic!("mark_resolved must resolve: {f:?}"));
    assert_eq!(outcome, ResolveOutcome::Resolved);
    assert_eq!(
        temp.read("f.txt"),
        b"hand fixed\n",
        "mark_resolved must not rewrite the file"
    );
    assert_eq!(git(temp.path(), &["show", ":f.txt"]), "hand fixed\n");
    assert_eq!(git_unmerged_for(&temp, "f.txt"), "");
}

#[test]
fn git_take_side_out_of_range_refuses_without_writing() {
    if !git_available() {
        println!("skip: git");
        return;
    }
    let temp = TempDir::new("git-take-out-of-range");
    make_git_conflict(&temp, "base\n", "main\n", "side\n");
    let before = temp.read("f.txt");

    let failure = conflicts::take_side(
        temp.path(),
        Backend::Git,
        path_var().as_os_str(),
        "f.txt",
        99,
    )
    .expect_err("side index 99 does not exist");
    assert!(
        !failure.wrote,
        "out-of-range take_side must not write: {failure:?}"
    );
    assert!(!failure.refusal.to_string().is_empty());
    assert_eq!(temp.read("f.txt"), before, "file untouched");
    assert!(
        !git_unmerged_for(&temp, "f.txt").is_empty(),
        "still conflicted"
    );
}

// ---------------------------------------------------------------- jj load

fn assert_jj_side(doc_side: &conflicts::ConflictSide, desc: &str, full_commit: &str) {
    assert!(
        doc_side.label.contains(&format!("\"{desc}\"")),
        "label must preserve jj's materialized label for {desc}: {:?}",
        doc_side.label
    );
    let token = doc_side
        .label
        .split_whitespace()
        .find(|t| t.len() == 8 && is_hex(t))
        .unwrap_or_else(|| {
            panic!(
                "label should carry the short commit id token: {:?}",
                doc_side.label
            )
        });
    assert!(
        full_commit.starts_with(token),
        "label commit token {token} must prefix full id {full_commit}"
    );
    if let Some(id) = &doc_side.id {
        assert!(is_hex(id), "jj side id hex: {id}");
        assert!(
            full_commit.starts_with(id.as_str())
                || id.as_str() == &full_commit[..8.min(full_commit.len())],
            "jj side id {id} must be the parsed commit id of {full_commit}"
        );
    }
}

#[test]
fn jj_load_two_sided_sides_base_raw_and_regions() {
    if !jj_available() {
        println!("skip: jj");
        return;
    }
    let temp = TempDir::new("jj-load-2");
    make_jj_conflict(&temp, 2);
    let commit_a = jj_commit_id(temp.path(), "side-a");
    let commit_b = jj_commit_id(temp.path(), "side-b");

    let doc = load_ok(&temp, Backend::Jj, "f.txt");
    assert_eq!(doc.backend, Backend::Jj);
    assert_eq!(doc.kind, ConflictContentKind::Text);
    assert_eq!(
        doc.sides.len(),
        2,
        "jj sides 1..N in materialized order: {doc:?}"
    );
    assert_eq!(
        present_bytes(&doc.sides[0]),
        b"A\n",
        "side 1 reconstructs true A, not a diff"
    );
    assert_eq!(
        present_bytes(&doc.sides[1]),
        b"B\n",
        "side 2 reconstructs true B"
    );
    assert_jj_side(&doc.sides[0], "A", &commit_a);
    assert_jj_side(&doc.sides[1], "B", &commit_b);

    let base = doc
        .base
        .as_ref()
        .expect("jj simple-conflict base is representable");
    assert_eq!(present_bytes(base), b"base\n");
    assert!(
        base.label.contains("base"),
        "base label names the base: {:?}",
        base.label
    );

    let raw = doc.raw.as_deref().expect("jj materialized raw text");
    assert!(
        raw.contains("<<<<<<< conflict"),
        "raw is jj materialisation: {raw:?}"
    );
    assert!(
        raw.contains("\"A\"") && raw.contains("\"B\""),
        "raw labels both sides: {raw:?}"
    );

    assert!(
        !doc.regions.is_empty(),
        "jj block safely parsed: {:?}",
        doc.regions
    );
    for region in &doc.regions {
        assert_eq!(region.sides.len(), 2, "jj region has N=2 sides: {region:?}");
    }
    let _: &ConflictRegion = &doc.regions[0];
}

#[test]
fn jj_load_three_sided_sides_labels_and_regions() {
    if !jj_available() {
        println!("skip: jj");
        return;
    }
    let temp = TempDir::new("jj-load-3");
    make_jj_conflict(&temp, 3);
    let commits = [
        jj_commit_id(temp.path(), "side-a"),
        jj_commit_id(temp.path(), "side-b"),
        jj_commit_id(temp.path(), "side-c"),
    ];

    let doc = load_ok(&temp, Backend::Jj, "f.txt");
    assert_eq!(doc.sides.len(), 3, "3-sided jj conflict: {doc:?}");
    for (i, expected) in ["A\n", "B\n", "C\n"].iter().enumerate() {
        assert_eq!(
            present_bytes(&doc.sides[i]),
            expected.as_bytes(),
            "side {i} full content"
        );
        assert_jj_side(&doc.sides[i], &expected.trim(), &commits[i]);
    }
    let base = doc.base.as_ref().expect("base representable");
    assert_eq!(present_bytes(base), b"base\n");
    assert!(!doc.regions.is_empty(), "regions parsed: {:?}", doc.regions);
    for region in &doc.regions {
        assert_eq!(region.sides.len(), 3, "jj region has N=3 sides: {region:?}");
    }
}

#[test]
fn jj_load_is_read_only_does_not_snapshot() {
    if !jj_available() {
        println!("skip: jj");
        return;
    }
    let temp = TempDir::new("jj-load-readonly");
    make_jj_conflict(&temp, 2);
    temp.write("dirty.txt", "dirty\n");
    let op_before = jj(
        temp.path(),
        &[
            "op",
            "log",
            "--no-graph",
            "-n",
            "1",
            "-T",
            "id",
            "--ignore-working-copy",
        ],
    );
    let at_before = jj(
        temp.path(),
        &[
            "log",
            "-r",
            "@",
            "--no-graph",
            "-T",
            "commit_id",
            "--ignore-working-copy",
        ],
    );

    let doc = load_ok(&temp, Backend::Jj, "f.txt");
    assert_eq!(doc.sides.len(), 2);
    assert_eq!(present_bytes(&doc.sides[0]), b"A\n");

    let op_after = jj(
        temp.path(),
        &[
            "op",
            "log",
            "--no-graph",
            "-n",
            "1",
            "-T",
            "id",
            "--ignore-working-copy",
        ],
    );
    let at_after = jj(
        temp.path(),
        &[
            "log",
            "-r",
            "@",
            "--no-graph",
            "-T",
            "commit_id",
            "--ignore-working-copy",
        ],
    );
    assert_eq!(
        op_before, op_after,
        "load must not snapshot/advance the op log"
    );
    assert_eq!(at_before, at_after, "load must not change @");
    assert_eq!(
        fs::read_to_string(temp.path().join("dirty.txt")).expect("dirty present"),
        "dirty\n"
    );
}

// ---------------------------------------------------------------- jj resolve

#[test]
fn jj_take_side_two_sided_both_sides_resolve() {
    if !jj_available() {
        println!("skip: jj");
        return;
    }
    for (index, expected) in [(0usize, "A\n"), (1usize, "B\n")] {
        let temp = TempDir::new(&format!("jj-take2-{index}"));
        make_jj_conflict(&temp, 2);
        let outcome = conflicts::take_side(
            temp.path(),
            Backend::Jj,
            path_var().as_os_str(),
            "f.txt",
            index,
        )
        .unwrap_or_else(|f| panic!("jj take_side {index} must resolve: {f:?}"));
        assert_eq!(outcome, ResolveOutcome::Resolved);
        assert_eq!(
            temp.read("f.txt"),
            expected.as_bytes(),
            "side {index} bytes written"
        );
        assert!(
            jj_clean(temp.path(), "f.txt"),
            "no remaining jj conflict after take_side {index}"
        );
    }
}

#[test]
fn jj_take_side_three_sided_third_side_resolves_beyond_builtin() {
    if !jj_available() {
        println!("skip: jj");
        return;
    }
    let temp = TempDir::new("jj-take3-third");
    make_jj_conflict(&temp, 3);

    let outcome =
        conflicts::take_side(temp.path(), Backend::Jj, path_var().as_os_str(), "f.txt", 2)
            .unwrap_or_else(|f| panic!("jj 3-sided take_side(2) must resolve: {f:?}"));
    assert_eq!(outcome, ResolveOutcome::Resolved);
    assert_eq!(temp.read("f.txt"), b"C\n", "exact third-side bytes");
    assert!(
        jj_clean(temp.path(), "f.txt"),
        "resolve --list clean after third-side take"
    );
}

#[test]
fn jj_resolve_with_bytes_clean_text_resolves() {
    if !jj_available() {
        println!("skip: jj");
        return;
    }
    let temp = TempDir::new("jj-resolve-bytes");
    make_jj_conflict(&temp, 2);

    let outcome = conflicts::resolve_with_bytes(
        temp.path(),
        Backend::Jj,
        path_var().as_os_str(),
        "f.txt",
        Some(b"merged\n"),
    )
    .unwrap_or_else(|f| panic!("clean merged text must resolve: {f:?}"));
    assert_eq!(outcome, ResolveOutcome::Resolved);
    assert_eq!(temp.read("f.txt"), b"merged\n");
    assert!(jj_clean(temp.path(), "f.txt"));
}

#[test]
fn jj_resolve_with_bytes_residual_markers_is_partial_and_still_listed() {
    if !jj_available() {
        println!("skip: jj");
        return;
    }
    let temp = TempDir::new("jj-resolve-partial");
    make_jj_conflict(&temp, 2);
    let residual = temp.read("f.txt");
    assert!(
        String::from_utf8_lossy(&residual).contains("<<<<<<< conflict"),
        "fixture carries a jj block"
    );

    let outcome = conflicts::resolve_with_bytes(
        temp.path(),
        Backend::Jj,
        path_var().as_os_str(),
        "f.txt",
        Some(&residual),
    )
    .unwrap_or_else(|f| {
        panic!("writing residual markers is a written Partial, not a failure: {f:?}")
    });
    match outcome {
        ResolveOutcome::Partial { message } => {
            assert!(!message.is_empty(), "Partial must explain itself")
        }
        other => panic!("residual jj markers must be Partial, got {other:?}"),
    }
    assert_eq!(
        temp.read("f.txt"),
        residual,
        "bytes were written despite Partial"
    );
    let listed = jj_snapshot_resolve_list(temp.path());
    assert!(
        listed
            .lines()
            .any(|l| l.split_whitespace().next() == Some("f.txt")),
        "path still listed after Partial: {listed:?}"
    );
}

#[test]
fn jj_mark_resolved_on_manually_cleaned_file_resolves() {
    if !jj_available() {
        println!("skip: jj");
        return;
    }
    let temp = TempDir::new("jj-mark-resolved");
    make_jj_conflict(&temp, 2);
    temp.write("f.txt", "hand fixed\n");

    let outcome =
        conflicts::mark_resolved(temp.path(), Backend::Jj, path_var().as_os_str(), "f.txt")
            .unwrap_or_else(|f| panic!("mark_resolved on clean file must resolve: {f:?}"));
    assert_eq!(outcome, ResolveOutcome::Resolved);
    assert_eq!(temp.read("f.txt"), b"hand fixed\n");
    assert!(jj_clean(temp.path(), "f.txt"));
}

// ---------------------------------------------------------------- safety

#[test]
fn backend_none_load_and_resolve_refuse_without_touching_files() {
    let temp = TempDir::new("backend-none");
    temp.write("f.txt", "keep me\n");

    let err = conflicts::load(temp.path(), Backend::None, path_var().as_os_str(), "f.txt")
        .expect_err("Backend::None load must refuse");
    assert!(!err.to_string().is_empty());

    let failure = conflicts::resolve_with_bytes(
        temp.path(),
        Backend::None,
        path_var().as_os_str(),
        "f.txt",
        Some(b"nope\n"),
    )
    .expect_err("Backend::None resolve_with_bytes must refuse");
    assert!(
        !failure.wrote,
        "no write may happen without a backend: {failure:?}"
    );

    let failure = conflicts::take_side(
        temp.path(),
        Backend::None,
        path_var().as_os_str(),
        "f.txt",
        0,
    )
    .expect_err("Backend::None take_side must refuse");
    assert!(!failure.wrote);

    let failure =
        conflicts::mark_resolved(temp.path(), Backend::None, path_var().as_os_str(), "f.txt")
            .expect_err("Backend::None mark_resolved must refuse");
    assert!(!failure.wrote);

    assert_eq!(temp.read("f.txt"), b"keep me\n", "file untouched");
}

#[test]
fn path_safety_refuses_escape_and_absolute_paths_without_writing_outside() {
    if !git_available() {
        println!("skip: git");
        return;
    }
    let temp = TempDir::new("path-safety");
    make_git_conflict(&temp, "base\n", "main\n", "side\n");
    let escape = temp.path().parent().expect("parent").join(format!(
        "deccy-escape-{}-{}.txt",
        std::process::id(),
        NEXT_DIR.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = fs::remove_file(&escape);
    let escape_str = escape.to_string_lossy().to_string();
    let rel_escape = format!("../{}", escape.file_name().expect("name").to_string_lossy());

    for bad in [rel_escape.as_str(), escape_str.as_str()] {
        let err = conflicts::load(temp.path(), Backend::Git, path_var().as_os_str(), bad)
            .expect_err("escaping/absolute load must refuse");
        assert!(!err.to_string().is_empty(), "load refusal for {bad}");
        let failure = conflicts::resolve_with_bytes(
            temp.path(),
            Backend::Git,
            path_var().as_os_str(),
            bad,
            Some(b"pwned\n"),
        )
        .expect_err("escaping/absolute resolve must refuse");
        assert!(
            !failure.wrote,
            "resolve of {bad} must not write: {failure:?}"
        );
        let failure =
            conflicts::take_side(temp.path(), Backend::Git, path_var().as_os_str(), bad, 0)
                .expect_err("escaping/absolute take_side must refuse");
        assert!(!failure.wrote, "take_side of {bad} must not write");
        assert!(
            !escape.exists(),
            "nothing written outside the root for {bad}"
        );
    }
    let _ = fs::remove_file(&escape);
    assert!(
        !git_unmerged_for(&temp, "f.txt").is_empty(),
        "real conflict untouched"
    );
}

// ---------------------------------------------------------------- judge-added regression tests

fn make_jj_conflict_contents(temp: &TempDir, a: &[u8], b: &[u8]) {
    jj(temp.path(), &["git", "init", "."]);
    temp.write("f.txt", "base\n");
    jj(temp.path(), &["describe", "-m", "base"]);
    jj(temp.path(), &["new", "-m", "A"]);
    temp.write_bytes("f.txt", a);
    jj(temp.path(), &["bookmark", "create", "side-a", "-r", "@"]);
    jj(temp.path(), &["new", "@-", "-m", "B"]);
    temp.write_bytes("f.txt", b);
    jj(temp.path(), &["bookmark", "create", "side-b", "-r", "@"]);
    jj(temp.path(), &["new", "side-a", "side-b", "-m", "merge"]);
    let listed = jj_output(
        temp.path(),
        &["resolve", "--list", "-r", "@", "--ignore-working-copy"],
    );
    assert!(
        String::from_utf8_lossy(&listed.stdout).contains("-sided conflict"),
        "jj fixture conflicted"
    );
}

#[test]
fn jj_load_multi_block_reconstructs_exact_sides_and_base() {
    if !jj_available() {
        println!("skip: jj");
        return;
    }
    let temp = TempDir::new("probe-jj-multi");
    jj(temp.path(), &["git", "init", "."]);
    temp.write("f.txt", "pre\nbase1\nmid\nbase2\npost\n");
    jj(temp.path(), &["describe", "-m", "base"]);
    jj(temp.path(), &["new", "-m", "A"]);
    temp.write("f.txt", "pre\nA1\nmid\nA2\npost\n");
    jj(temp.path(), &["bookmark", "create", "side-a", "-r", "@"]);
    jj(temp.path(), &["new", "@-", "-m", "B"]);
    temp.write("f.txt", "pre\nB1\nmid\nB2\npost\n");
    jj(temp.path(), &["bookmark", "create", "side-b", "-r", "@"]);
    jj(temp.path(), &["new", "side-a", "side-b", "-m", "merge"]);
    let doc = load_ok(&temp, Backend::Jj, "f.txt");
    assert_eq!(doc.sides.len(), 2, "{doc:?}");
    assert_eq!(present_bytes(&doc.sides[0]), b"pre\nA1\nmid\nA2\npost\n");
    assert_eq!(present_bytes(&doc.sides[1]), b"pre\nB1\nmid\nB2\npost\n");
    assert_eq!(
        present_bytes(doc.base.as_ref().expect("base")),
        b"pre\nbase1\nmid\nbase2\npost\n"
    );
    assert_eq!(doc.regions.len(), 2, "{:?}", doc.regions);
    let outcome =
        conflicts::take_side(temp.path(), Backend::Jj, path_var().as_os_str(), "f.txt", 1)
            .unwrap_or_else(|f| panic!("{f:?}"));
    assert_eq!(outcome, ResolveOutcome::Resolved);
    assert_eq!(temp.read("f.txt"), b"pre\nB1\nmid\nB2\npost\n");
    assert!(jj_clean(temp.path(), "f.txt"));
}

#[test]
fn jj_load_marker_like_side_content_reconstructs_exactly() {
    if !jj_available() {
        println!("skip: jj");
        return;
    }
    let temp = TempDir::new("probe-jj-markerlike");
    let mut a_content =
        String::from("+++++++ not-a-segment\n=======\n<<<<<<< fake\n%%%%%%% fake\n");
    a_content.push_str(&"\\".repeat(7));
    a_content.push_str(" fake\nA\n");
    make_jj_conflict_contents(&temp, a_content.as_bytes(), b"B\n");
    let doc = load_ok(&temp, Backend::Jj, "f.txt");
    assert_eq!(doc.sides.len(), 2, "marker-like: {doc:?}");
    assert_eq!(present_bytes(&doc.sides[0]), a_content.as_bytes());
    assert_eq!(present_bytes(&doc.sides[1]), b"B\n");
    assert_eq!(present_bytes(doc.base.as_ref().expect("base")), b"base\n");
    assert!(!doc.regions.is_empty(), "{:?}", doc.regions);
    let outcome =
        conflicts::take_side(temp.path(), Backend::Jj, path_var().as_os_str(), "f.txt", 0)
            .unwrap_or_else(|f| panic!("{f:?}"));
    assert_eq!(outcome, ResolveOutcome::Resolved);
    assert_eq!(temp.read("f.txt"), a_content.as_bytes());
    assert!(jj_clean(temp.path(), "f.txt"));
}

#[test]
fn jj_load_binary_conflict_exposes_sides() {
    if !jj_available() {
        println!("skip: jj");
        return;
    }
    let temp = TempDir::new("probe-jj-binary");
    make_jj_conflict_contents(&temp, b"A\x00x\n", b"B\x00x\n");
    let doc = load_ok(&temp, Backend::Jj, "f.txt");
    assert_eq!(doc.sides.len(), 2, "jj binary sides: {doc:?}");
    assert_eq!(present_bytes(&doc.sides[0]), b"A\x00x\n");
    assert_eq!(present_bytes(&doc.sides[1]), b"B\x00x\n");
}

#[test]
fn jj_load_missing_working_file_still_exposes_sides() {
    if !jj_available() {
        println!("skip: jj");
        return;
    }
    let temp = TempDir::new("probe-jj-missing");
    make_jj_conflict(&temp, 2);
    fs::remove_file(temp.path().join("f.txt")).unwrap();
    let doc = load_ok(&temp, Backend::Jj, "f.txt");
    assert_eq!(doc.sides.len(), 2, "missing working file sides: {doc:?}");
}

#[test]
fn git_take_side_on_non_conflicted_path_refuses_without_deleting() {
    if !git_available() {
        println!("skip: git");
        return;
    }
    let temp = TempDir::new("probe-git-clean-take");
    git(temp.path(), &["init", "--initial-branch=main", "."]);
    temp.write("f.txt", "clean\n");
    git(temp.path(), &["add", "-A"]);
    git(temp.path(), &["commit", "-m", "base"]);
    let failure = conflicts::take_side(
        temp.path(),
        Backend::Git,
        path_var().as_os_str(),
        "f.txt",
        0,
    )
    .expect_err("take_side on clean path must refuse");
    assert!(!failure.wrote, "{failure:?}");
    assert_eq!(
        temp.read("f.txt"),
        b"clean\n",
        "clean file must not be deleted"
    );
}

#[test]
fn symlink_conflict_path_is_refused_without_touching_target() {
    if !git_available() {
        println!("skip: git");
        return;
    }
    let temp = TempDir::new("probe-symlink");
    make_git_conflict(&temp, "base\n", "main\n", "side\n");
    temp.write("victim.txt", "victim\n");
    fs::remove_file(temp.path().join("f.txt")).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink("victim.txt", temp.path().join("f.txt")).unwrap();
    let err = conflicts::load(temp.path(), Backend::Git, path_var().as_os_str(), "f.txt");
    assert!(err.is_err(), "symlink load must refuse: {err:?}");
    let failure = conflicts::resolve_with_bytes(
        temp.path(),
        Backend::Git,
        path_var().as_os_str(),
        "f.txt",
        Some(b"pwned\n"),
    );
    assert!(
        failure.is_err() && !failure.as_ref().unwrap_err().wrote,
        "{failure:?}"
    );
    assert_eq!(temp.read("victim.txt"), b"victim\n");
}
