//! Stage 1 (red) contract tests for read-only VCS conflict awareness.
//!
//! These tests pin the future production contract in `crate::conflicts`
//! (`ConflictRole` / `ConflictRow` / `ConflictPath` / `ConflictState` / `list`)
//! and the `Model::load` / `Model::from_snapshot` integration. They use real
//! temporary git and jj repositories; no production behavior beyond the
//! `conflicts` skeleton stub exists yet, so the run is expected to fail.

use std::env;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

use deccy::vcs::Backend;

use crate::conflicts::{self, ConflictPath, ConflictRole, ConflictRow, ConflictState};
use crate::model::Model;

static NEXT_DIR: AtomicUsize = AtomicUsize::new(0);

fn path_var() -> OsString {
    env::var_os("PATH").unwrap_or_default()
}

/// deccy ids are 32 reverse-hex characters (`k..z`), not 0-9a-f.
fn id(letter: char) -> String {
    letter.to_string().repeat(32)
}

fn record_id() -> String {
    id('z')
}
fn rationale_id() -> String {
    id('y')
}
fn claim_id() -> String {
    id('x')
}

/// A fresh directory under the process temp dir, removed on drop.
struct TempDir {
    root: PathBuf,
}

impl TempDir {
    fn new(name: &str) -> TempDir {
        let unique = format!(
            "deccy-gui-conflict-{name}-{}-{}",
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
        let full = self.root.join(relative);
        if let Some(parent) = full.parent() {
            fs::create_dir_all(parent).expect("create parent dir");
        }
        fs::write(&full, text).expect("write fixture file");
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
        .map(|output| output.status.success())
        .unwrap_or(false)
}

fn jj_available() -> bool {
    Command::new("jj")
        .arg("--version")
        .output()
        .map(|output| output.status.success())
        .unwrap_or(false)
}

fn git(root: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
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
        .unwrap_or_else(|error| panic!("run git {args:?}: {error}"));
    assert!(
        output.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).to_string()
}

/// A git command whose failure is the point (a conflicting merge).
fn git_may_fail(root: &Path, args: &[&str]) -> bool {
    let output = Command::new("git")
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
        .unwrap_or_else(|error| panic!("run git {args:?}: {error}"));
    output.status.success()
}

fn jj(root: &Path, args: &[&str]) -> String {
    let output = Command::new("jj")
        .current_dir(root)
        .env("JJ_USER", "deccy gui tests")
        .env("JJ_EMAIL", "tests@deccy.invalid")
        .args(args)
        .output()
        .unwrap_or_else(|error| panic!("run jj {args:?}: {error}"));
    assert!(
        output.status.success(),
        "jj {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).to_string()
}

// -----------------------------------------------------------------------------------------
// `conflicts::list` on its own

#[test]
fn list_none_backend_is_ok_empty() {
    let temp = TempDir::new("none-backend");
    let listed = conflicts::list(temp.path(), Backend::None, path_var().as_os_str())
        .unwrap_or_else(|refusal| {
            panic!("Backend::None must list nothing, got refusal: {refusal}")
        });
    assert!(
        listed.is_empty(),
        "Backend::None lists no conflicts: {listed:?}"
    );
}

#[test]
fn git_list_clean_repo_is_ok_empty() {
    if !git_available() {
        println!("skip: git is not on PATH");
        return;
    }
    let temp = TempDir::new("git-clean");
    git(temp.path(), &["init", "--initial-branch=main", "."]);
    temp.write("f.txt", "base\n");
    git(temp.path(), &["add", "-A"]);
    git(temp.path(), &["commit", "-m", "base"]);

    let listed = conflicts::list(temp.path(), Backend::Git, path_var().as_os_str())
        .unwrap_or_else(|refusal| panic!("a clean git repo must list clean: {refusal}"));
    assert!(
        listed.is_empty(),
        "a clean repo has no conflicts: {listed:?}"
    );
}

/// Build a real git merge conflict over `f.txt`, `other.txt` and `space file.txt`.
fn make_git_conflict_repo(temp: &TempDir) {
    git(temp.path(), &["init", "--initial-branch=main", "."]);
    for name in ["f.txt", "other.txt", "space file.txt"] {
        temp.write(name, "base\n");
    }
    git(temp.path(), &["add", "-A"]);
    git(temp.path(), &["commit", "-m", "base"]);

    git(temp.path(), &["checkout", "-b", "side"]);
    for name in ["f.txt", "other.txt", "space file.txt"] {
        temp.write(name, "side\n");
    }
    git(temp.path(), &["add", "-A"]);
    git(temp.path(), &["commit", "-m", "side"]);

    git(temp.path(), &["checkout", "main"]);
    for name in ["f.txt", "other.txt", "space file.txt"] {
        temp.write(name, "main\n");
    }
    git(temp.path(), &["add", "-A"]);
    git(temp.path(), &["commit", "-m", "main"]);

    let merged = git_may_fail(temp.path(), &["merge", "side"]);
    assert!(!merged, "the fixture merge must conflict");
}

#[test]
fn git_list_reports_deduped_sorted_conflicts_with_none_side_count() {
    if !git_available() {
        println!("skip: git is not on PATH");
        return;
    }
    let temp = TempDir::new("git-conflicts");
    make_git_conflict_repo(&temp);

    let listed = conflicts::list(temp.path(), Backend::Git, path_var().as_os_str()).unwrap_or_else(
        |refusal| panic!("git ls-files -u must succeed in the fixture repo: {refusal}"),
    );
    assert_eq!(
        listed,
        vec![
            ConflictPath {
                path: "f.txt".to_string(),
                side_count: None,
            },
            ConflictPath {
                path: "other.txt".to_string(),
                side_count: None,
            },
            // A space in the path must survive parsing intact.
            ConflictPath {
                path: "space file.txt".to_string(),
                side_count: None,
            },
        ],
        "git conflicts are deduplicated (one row per path despite 3 index stages), \
         normalized, sorted, and carry no side count"
    );
}

#[test]
fn git_list_refuses_on_a_non_repository() {
    if !git_available() {
        println!("skip: git is not on PATH");
        return;
    }
    let temp = TempDir::new("git-not-a-repo");
    let error = conflicts::list(temp.path(), Backend::Git, path_var().as_os_str())
        .expect_err("git ls-files -u outside a repository must refuse, not guess");
    let rendered = error.to_string();
    assert!(
        rendered.to_lowercase().contains("git"),
        "the refusal must name the binary: {rendered}"
    );
}

/// Build a genuine jj conflict: diverge `sides` children of a base commit that
/// each rewrite `f.txt` and `space file.txt`, then merge them all into `@`.
fn make_jj_conflict_repo(temp: &TempDir, sides: usize) {
    assert!((2..=3).contains(&sides), "fixture supports 2 or 3 sides");
    jj(temp.path(), &["git", "init", "."]);
    temp.write("f.txt", "base\n");
    temp.write("space file.txt", "base space\n");
    jj(temp.path(), &["describe", "-m", "base"]);

    let labels: Vec<&str> = ["A", "B", "C"][..sides].to_vec();
    for (index, label) in labels.iter().enumerate() {
        if index == 0 {
            jj(temp.path(), &["new", "-m", label]);
        } else {
            // `@` is the previous side; `@-` is the shared base.
            jj(temp.path(), &["new", "@-", "-m", label]);
        }
        temp.write("f.txt", &format!("{label}\n"));
        temp.write("space file.txt", &format!("{label} space\n"));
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
    let bookmarks: Vec<String> = labels
        .iter()
        .map(|label| format!("side-{}", label.to_lowercase()))
        .collect();
    let mut merge_args: Vec<&str> = vec!["new"];
    merge_args.extend(bookmarks.iter().map(String::as_str));
    merge_args.extend(["-m", "merge"]);
    jj(temp.path(), &merge_args);

    let listed = jj(
        temp.path(),
        &["resolve", "--list", "-r", "@", "--ignore-working-copy"],
    );
    assert!(
        listed.contains("-sided conflict"),
        "the jj fixture must really be conflicted, resolve --list said: {listed:?}"
    );
}

fn expected_jj_paths(sides: usize) -> Vec<ConflictPath> {
    vec![
        ConflictPath {
            path: "f.txt".to_string(),
            side_count: Some(sides),
        },
        ConflictPath {
            path: "space file.txt".to_string(),
            side_count: Some(sides),
        },
    ]
}

#[test]
fn jj_list_clean_repo_is_ok_empty() {
    if !jj_available() {
        println!("skip: jj is not on PATH");
        return;
    }
    let temp = TempDir::new("jj-clean");
    jj(temp.path(), &["git", "init", "."]);
    temp.write("f.txt", "base\n");
    jj(temp.path(), &["describe", "-m", "base"]);

    let listed = conflicts::list(temp.path(), Backend::Jj, path_var().as_os_str())
        .unwrap_or_else(|refusal| panic!("a clean jj repo must list clean: {refusal}"));
    assert!(
        listed.is_empty(),
        "a clean repo has no conflicts: {listed:?}"
    );
}

#[test]
fn jj_list_reports_two_sided_conflicts_including_space_path() {
    if !jj_available() {
        println!("skip: jj is not on PATH");
        return;
    }
    let temp = TempDir::new("jj-two-sided");
    make_jj_conflict_repo(&temp, 2);

    let listed = conflicts::list(temp.path(), Backend::Jj, path_var().as_os_str()).unwrap_or_else(
        |refusal| panic!("jj resolve --list must succeed on the conflicted fixture: {refusal}"),
    );
    assert_eq!(
        listed,
        expected_jj_paths(2),
        "jj conflicts carry Some(2) from \"2-sided conflict\", are sorted, and a \
         space in the path is not truncated at the first whitespace"
    );
}

#[test]
fn jj_list_reports_three_sided_conflict() {
    if !jj_available() {
        println!("skip: jj is not on PATH");
        return;
    }
    let temp = TempDir::new("jj-three-sided");
    make_jj_conflict_repo(&temp, 3);

    let listed = conflicts::list(temp.path(), Backend::Jj, path_var().as_os_str()).unwrap_or_else(
        |refusal| panic!("jj resolve --list must succeed on the 3-sided fixture: {refusal}"),
    );
    assert_eq!(
        listed,
        expected_jj_paths(3),
        "merging three divergent sides yields Some(3) per conflicted path"
    );
}

#[test]
fn jj_list_does_not_snapshot_a_dirty_working_copy() {
    if !jj_available() {
        println!("skip: jj is not on PATH");
        return;
    }
    let temp = TempDir::new("jj-readonly-audit");
    make_jj_conflict_repo(&temp, 2);

    // Dirty the working copy without snapshotting it: no jj command runs
    // between this write and the `list` call below except `--ignore-working-copy`
    // reads, so a snapshotting `list` would move the operation log / `@`.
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

    let listed = conflicts::list(temp.path(), Backend::Jj, path_var().as_os_str()).unwrap_or_else(
        |refusal| panic!("listing conflicts must succeed under --ignore-working-copy: {refusal}"),
    );
    assert_eq!(
        listed,
        expected_jj_paths(2),
        "conflicts under @ are still reported"
    );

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
        "a read-only list must not advance the jj operation log (no working-copy snapshot)"
    );
    assert_eq!(
        at_before, at_after,
        "a read-only list must not change the working-copy commit @"
    );
    assert_eq!(
        fs::read_to_string(temp.path().join("dirty.txt")).expect("dirty file still present"),
        "dirty\n",
        "listing must not touch working-copy files"
    );
}

// -----------------------------------------------------------------------------------------
// A valid deccy store, conflicted four ways (record / rationale / claim / other)

fn decision_json(id: &str, title: &str, claims: &str, rationale: Option<&str>) -> String {
    let rationale = match rationale {
        Some(pointer) => format!("\"{pointer}\""),
        None => "null".to_string(),
    };
    format!(
        "{{\n  \"claims\": {claims},\n  \"id\": \"{id}\",\n  \"kind\": \"decision\",\n  \"rationale\": {rationale},\n  \"title\": \"{title}\",\n  \"type\": \"text\"\n}}\n"
    )
}

/// Write every store file for one variant. The rationale/claim node *records*
/// are byte-identical across variants (they must not conflict); the record
/// node's title line, the rationale prose, the claimed file and `notes.txt`
/// differ per variant on the same lines, so a two-way merge conflicts there.
fn write_store_variant(temp: &TempDir, variant: &str) {
    let recorded = deccy::canonical::blob_digest(b"alpha\n");
    let claim_json = format!("{{\"alpha.md\": \"{recorded}\"}}");

    temp.write(
        &format!(".deccy/nodes/{}.json", record_id()),
        &decision_json(&record_id(), &format!("{variant} title"), "{}", None),
    );
    temp.write(
        &format!(".deccy/nodes/{}.json", rationale_id()),
        &decision_json(
            &rationale_id(),
            "Rationale node",
            "{}",
            Some("rationale/b.md"),
        ),
    );
    temp.write(
        &format!(".deccy/nodes/{}.json", claim_id()),
        &decision_json(&claim_id(), "Claim node", &claim_json, None),
    );
    temp.write(".deccy/rationale/b.md", &format!("rationale {variant}\n"));
    if variant == "base" {
        temp.write("alpha.md", "alpha\n");
    } else {
        temp.write("alpha.md", &format!("alpha {variant}\n"));
    }
    temp.write("notes.txt", &format!("notes {variant}\n"));
}

fn make_git_conflicted_store(temp: &TempDir) {
    git(temp.path(), &["init", "--initial-branch=main", "."]);
    write_store_variant(temp, "base");
    git(temp.path(), &["add", "-A"]);
    git(temp.path(), &["commit", "-m", "base store"]);

    git(temp.path(), &["checkout", "-b", "side"]);
    write_store_variant(temp, "side");
    git(temp.path(), &["add", "-A"]);
    git(temp.path(), &["commit", "-m", "side store"]);

    git(temp.path(), &["checkout", "main"]);
    write_store_variant(temp, "main");
    git(temp.path(), &["add", "-A"]);
    git(temp.path(), &["commit", "-m", "main store"]);

    let merged = git_may_fail(temp.path(), &["merge", "side"]);
    assert!(!merged, "the store merge must conflict");
}

fn make_jj_conflicted_store(temp: &TempDir) {
    jj(temp.path(), &["git", "init", "."]);
    write_store_variant(temp, "base");
    jj(temp.path(), &["describe", "-m", "base store"]);

    jj(temp.path(), &["new", "-m", "A"]);
    write_store_variant(temp, "side");
    jj(temp.path(), &["bookmark", "create", "side-a", "-r", "@"]);

    jj(temp.path(), &["new", "@-", "-m", "B"]);
    write_store_variant(temp, "main");
    jj(temp.path(), &["bookmark", "create", "side-b", "-r", "@"]);

    jj(temp.path(), &["new", "side-a", "side-b", "-m", "merge"]);
}

fn expected_rows(side_count: Option<usize>) -> Vec<ConflictRow> {
    vec![
        ConflictRow {
            path: format!(".deccy/nodes/{}.json", record_id()),
            role: ConflictRole::Record { id: record_id() },
            side_count,
        },
        ConflictRow {
            path: ".deccy/rationale/b.md".to_string(),
            role: ConflictRole::Rationale {
                node: rationale_id(),
                path: ".deccy/rationale/b.md".to_string(),
            },
            side_count,
        },
        ConflictRow {
            path: "alpha.md".to_string(),
            role: ConflictRole::Claim {
                owners: vec![claim_id()],
                path: "alpha.md".to_string(),
            },
            side_count,
        },
        ConflictRow {
            path: "notes.txt".to_string(),
            role: ConflictRole::Other,
            side_count,
        },
    ]
}

fn assert_conflicted_store_model(model: &Model, side_count: Option<usize>) {
    assert_eq!(
        model.conflicts,
        ConflictState::Ready(expected_rows(side_count)),
        "rows are sorted by role (Record, Rationale, Claim, Other), then path"
    );
    assert!(
        !model.nodes.contains_key(&record_id()),
        "the conflicted record node must be omitted, nodes: {:?}",
        model.nodes.keys().collect::<Vec<_>>()
    );
    assert!(
        model.nodes.contains_key(&rationale_id()),
        "the rationale node's record itself is not conflicted, so it loads"
    );
    assert!(
        model.nodes.contains_key(&claim_id()),
        "the claiming node's record itself is not conflicted, so it loads"
    );
    assert_eq!(
        model.counts.conflicted, 1,
        "counts.conflicted must equal the graph's conflicted count: {:?}",
        model.counts
    );
    assert_eq!(
        model.counts.broken, 0,
        "a conflicted record is refused as conflicted, never broken: {:?}",
        model.counts
    );
    let record_path = format!(".deccy/nodes/{}.json", record_id());
    assert!(
        model
            .findings
            .iter()
            .any(|finding| { finding.code == "conflicted" && finding.line.contains(&record_path) }),
        "expected a `conflicted` finding naming {record_path}, findings: {:#?}",
        model
            .findings
            .iter()
            .map(|finding| (finding.code.clone(), finding.line.clone()))
            .collect::<Vec<_>>()
    );
    assert!(
        !model
            .findings
            .iter()
            .any(|finding| finding.code == "broken"),
        "no finding may call the conflicted record broken: {:#?}",
        model
            .findings
            .iter()
            .map(|finding| (finding.code.clone(), finding.line.clone()))
            .collect::<Vec<_>>()
    );
}

// -----------------------------------------------------------------------------------------
// `Model::load` / `Graph::load_with_conflicts` integration

#[test]
fn load_without_vcs_is_no_vcs() {
    let temp = TempDir::new("load-no-vcs");
    write_store_variant(&temp, "base");
    assert!(
        !temp.path().join(".git").exists() && !temp.path().join(".jj").exists(),
        "the fixture has no repository"
    );

    let model =
        Model::load(temp.path()).unwrap_or_else(|error| panic!("a plain store must load: {error}"));
    assert_eq!(model.vcs, Backend::None);
    assert_eq!(
        model.conflicts,
        ConflictState::NoVcs,
        "with no backend the conflict state is NoVcs"
    );
    assert_eq!(model.counts.conflicted, 0, "counts: {:?}", model.counts);
    assert_eq!(
        model.counts.nodes, 3,
        "all three nodes load: {:?}",
        model.counts
    );
}

#[test]
fn load_clean_git_store_is_clean() {
    if !git_available() {
        println!("skip: git is not on PATH");
        return;
    }
    let temp = TempDir::new("load-git-clean");
    git(temp.path(), &["init", "--initial-branch=main", "."]);
    write_store_variant(&temp, "base");
    git(temp.path(), &["add", "-A"]);
    git(temp.path(), &["commit", "-m", "clean store"]);

    let model = Model::load(temp.path())
        .unwrap_or_else(|error| panic!("a clean git store must load: {error}"));
    assert_eq!(model.vcs, Backend::Git);
    assert_eq!(
        model.conflicts,
        ConflictState::Clean,
        "a successful empty conflict listing is Clean"
    );
    assert_eq!(model.counts.conflicted, 0, "counts: {:?}", model.counts);
    assert_eq!(model.counts.nodes, 3, "counts: {:?}", model.counts);
}

#[test]
fn load_git_conflicted_store_classifies_roles_and_refuses_record() {
    if !git_available() {
        println!("skip: git is not on PATH");
        return;
    }
    let temp = TempDir::new("load-git-conflicted");
    make_git_conflicted_store(&temp);

    // Sanity: the working tree really is mid-merge-conflict on the record file.
    let record_text = fs::read_to_string(
        temp.path()
            .join(format!(".deccy/nodes/{}.json", record_id())),
    )
    .expect("conflicted record file exists");
    assert!(
        record_text.contains("<<<<<<<"),
        "the fixture record must carry conflict markers: {record_text:?}"
    );

    let model = Model::load(temp.path())
        .unwrap_or_else(|error| panic!("a conflicted store must still load: {error}"));
    assert_eq!(model.vcs, Backend::Git);
    assert_conflicted_store_model(&model, None);
}

#[test]
fn load_jj_conflicted_store_classifies_roles_and_refuses_record() {
    if !jj_available() {
        println!("skip: jj is not on PATH");
        return;
    }
    let temp = TempDir::new("load-jj-conflicted");
    make_jj_conflicted_store(&temp);

    let model = Model::load(temp.path())
        .unwrap_or_else(|error| panic!("a jj-conflicted store must still load: {error}"));
    assert_eq!(model.vcs, Backend::Jj);
    assert_conflicted_store_model(&model, Some(2));
}

#[test]
fn graph_load_with_conflicts_refuses_path_listed_by_conflicts_list() {
    if !git_available() {
        println!("skip: git is not on PATH");
        return;
    }
    let temp = TempDir::new("graph-with-conflicts");
    make_git_conflicted_store(&temp);

    let listed = conflicts::list(temp.path(), Backend::Git, path_var().as_os_str())
        .unwrap_or_else(|refusal| panic!("listing the fixture conflicts: {refusal}"));
    let paths: Vec<String> = listed.iter().map(|row| row.path.clone()).collect();
    assert!(
        paths.contains(&format!(".deccy/nodes/{}.json", record_id())),
        "the listed paths must include the record file: {paths:?}"
    );

    let graph = deccy::graph::Graph::load_with_conflicts(temp.path(), &paths)
        .unwrap_or_else(|refusal| panic!("load_with_conflicts must succeed: {refusal}"));
    assert_eq!(
        graph.conflicted.len(),
        1,
        "exactly the record node is conflicted"
    );
    assert_eq!(graph.conflicted[0].id, record_id());
    assert_eq!(
        graph.conflicted[0].path,
        format!(".deccy/nodes/{}.json", record_id())
    );
    assert!(
        graph.broken.is_empty(),
        "the conflicted record must not also be broken: {:?}",
        graph.broken
    );
    assert!(
        !graph.nodes.contains_key(&record_id()),
        "the conflicted record is not parsed into a node"
    );
    assert!(
        graph.nodes.contains_key(&rationale_id()) && graph.nodes.contains_key(&claim_id()),
        "unconflicted records still load"
    );
}

#[test]
fn load_with_refused_listing_still_loads_and_marks_refused() {
    if !git_available() {
        println!("skip: git is not on PATH");
        return;
    }
    let temp = TempDir::new("load-refused-listing");
    // A valid (empty) store plus a `.git` directory that is not a repository:
    // backend detection sees git, but `git ls-files -u` refuses.
    fs::create_dir_all(temp.path().join(".deccy/nodes")).expect("nodes dir");
    fs::create_dir_all(temp.path().join(".git")).expect("broken .git dir");

    let model = Model::load(temp.path()).unwrap_or_else(|error| {
        panic!("a refused conflict listing must not fail the whole load: {error}")
    });
    assert_eq!(model.vcs, Backend::Git, "detection sees the .git directory");
    match &model.conflicts {
        ConflictState::Refused(refusal) => {
            assert!(
                !refusal.to_string().is_empty(),
                "the refusal must carry its cause"
            );
        }
        other => panic!("a refused listing must surface as ConflictState::Refused, got {other:?}"),
    }
    assert_eq!(
        model.counts.nodes, 0,
        "the graph still loaded: {:?}",
        model.counts
    );
    assert_eq!(model.counts.conflicted, 0, "counts: {:?}", model.counts);
}

#[test]
fn from_snapshot_has_no_working_tree_conflicts() {
    let temp = TempDir::new("from-snapshot");
    let snapshot = deccy::diff::Snapshot::new();

    let no_vcs = Model::from_snapshot(temp.path(), &snapshot, Backend::None);
    assert!(
        matches!(
            no_vcs.conflicts,
            ConflictState::NoVcs | ConflictState::Clean
        ),
        "a snapshot model carries no working-tree conflicts, got {:?}",
        no_vcs.conflicts
    );
    assert_eq!(no_vcs.counts.conflicted, 0, "counts: {:?}", no_vcs.counts);

    let git_side = Model::from_snapshot(temp.path(), &snapshot, Backend::Git);
    assert!(
        matches!(
            git_side.conflicts,
            ConflictState::NoVcs | ConflictState::Clean
        ),
        "a snapshot model carries no working-tree conflicts, got {:?}",
        git_side.conflicts
    );
    assert!(
        !matches!(
            git_side.conflicts,
            ConflictState::Ready(_) | ConflictState::Refused(_)
        ),
        "a revision side is never Ready/Refused: {:?}",
        git_side.conflicts
    );
}

#[test]
fn conflict_state_ready_clone_and_equality_are_available() {
    let state = ConflictState::Ready(expected_rows(None));
    let cloned = state.clone();
    assert_eq!(state, cloned, "ConflictState must be Clone + PartialEq");
    assert_eq!(
        format!("{state:?}").contains("Ready"),
        true,
        "ConflictState must be Debug"
    );
    let _path_var: &OsStr = path_var().as_os_str();
}

// -----------------------------------------------------------------------------------------
// Judge-added tests (Stage 1 review)

#[test]
fn git_list_preserves_non_ascii_tab_and_space_padded_names() {
    if !git_available() {
        println!("skip: git is not on PATH");
        return;
    }
    let temp = TempDir::new("git-weird-names");
    let names = [" lead.txt", "café.txt", "tab\tfile.txt", "trail.txt "];
    git(temp.path(), &["init", "--initial-branch=main", "."]);
    for name in names {
        temp.write(name, "base\n");
    }
    git(temp.path(), &["add", "-A"]);
    git(temp.path(), &["commit", "-m", "base"]);

    git(temp.path(), &["checkout", "-b", "side"]);
    for name in names {
        temp.write(name, "side\n");
    }
    git(temp.path(), &["add", "-A"]);
    git(temp.path(), &["commit", "-m", "side"]);

    git(temp.path(), &["checkout", "main"]);
    for name in names {
        temp.write(name, "main\n");
    }
    git(temp.path(), &["add", "-A"]);
    git(temp.path(), &["commit", "-m", "main"]);

    let merged = git_may_fail(temp.path(), &["merge", "side"]);
    assert!(!merged, "the fixture merge must conflict");

    let listed = conflicts::list(temp.path(), Backend::Git, path_var().as_os_str())
        .unwrap_or_else(|refusal| panic!("git listing must succeed: {refusal}"));
    assert_eq!(
        listed,
        names
            .iter()
            .map(|name| ConflictPath {
                path: name.to_string(),
                side_count: None,
            })
            .collect::<Vec<_>>(),
        "git must report repo-relative paths verbatim (sorted): no C-quoting of \
         tab/non-ASCII names and no trimming of leading/trailing-space names"
    );
}

#[test]
fn git_list_refusal_on_non_repository_names_command_and_stderr() {
    if !git_available() {
        println!("skip: git is not on PATH");
        return;
    }
    let temp = TempDir::new("git-refusal-evidence");
    let error = conflicts::list(temp.path(), Backend::Git, path_var().as_os_str())
        .expect_err("git outside a repository must refuse");
    let rendered = error.to_string();
    assert!(
        rendered.contains("git") && rendered.contains("ls-files -u"),
        "the refusal evidence must name the binary and the command, got: {rendered}"
    );
    assert!(
        rendered.contains("not a git repository"),
        "the refusal evidence must carry git's stderr, got: {rendered}"
    );
}
