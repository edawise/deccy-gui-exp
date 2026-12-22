//! Stage 5 (red) tests: per-region text conflict resolution.
//!
//! Pins the contract green must implement:
//! - `conflicts::RegionChoice` / `region_choices_needed` / `resolve_regions`
//!   rebuilding a whole file from a parsed `ConflictDocument` (git + jj,
//!   multi-block, exact bytes, pure).
//! - `ConflictView::region_choices` draft state, workspace region section
//!   (per-region side/both/base buttons, preview, `apply regions`), and
//!   `AppView::set_conflict_region_choice` / `apply_conflict_regions`
//!   (busy/no-selection guards, incomplete-choice refusal, changed-on-disk
//!   guard, sync write through `resolve_with_bytes` + outcome lifecycle).
//!
//! Expected to fail against the skeleton stubs.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use deccy::vcs::Backend;

use crate::agent_ui::AgentStatus;
use crate::conflict_view::{self, ConflictView};
use crate::conflicts::{
    self, ConflictContentKind, ConflictDocument, ConflictRegion, RegionChoice,
};
use crate::view::AppView;

static NEXT_DIR: AtomicUsize = AtomicUsize::new(0);

fn unique_root(name: &str) -> PathBuf {
    let unique = format!(
        "deccy-gui-conflict-regions-{name}-{}-{}",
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

fn path_var() -> std::ffi::OsString {
    env::var_os("PATH").unwrap_or_default()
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
    fn read_text(&self, relative: &str) -> String {
        String::from_utf8(self.read(relative)).expect("fixture file is utf8")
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

fn jj_resolve_list(root: &Path) -> String {
    jj(root, &["status"]);
    let out = jj_output(root, &["resolve", "--list", "-r", "@", "--ignore-working-copy"]);
    if out.status.success() {
        String::from_utf8_lossy(&out.stdout).to_string()
    } else {
        let stderr = String::from_utf8_lossy(&out.stderr).to_string();
        assert!(
            stderr.contains("No conflicts found")
                || String::from_utf8_lossy(&out.stdout).contains("No conflicts found"),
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

/// Real git merge conflict. `files` are `(path, base, ours, theirs)`;
/// `diff3` merges with `merge.conflictStyle=diff3` so regions carry a base.
fn make_git_fixture(
    name: &str,
    files: &[(&str, &str, &str, &str)],
    diff3: bool,
) -> Fixture {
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
    if diff3 {
        git(&root, &["config", "merge.conflictStyle", "diff3"]);
    }
    assert!(
        !git_may_fail(&root, &["merge", "side"]),
        "fixture merge must conflict"
    );
    let node = write_store(&root);
    Fixture { root, node }
}

const SINGLE_BASE: &str = "pre\nbase line\npost\n";
const SINGLE_OURS: &str = "pre\nours line\npost\n";
const SINGLE_THEIRS: &str = "pre\ntheirs line\npost\n";

const MULTI_BASE: &str =
    "pre\nbase-top\nmid1\nmid2\nmid3\nmid4\nmid5\nmid6\nbase-bot\npost\n";
const MULTI_MAIN: &str =
    "pre\nmain-top\nmid1\nmid2\nmid3\nmid4\nmid5\nmid6\nmain-bot\npost\n";
const MULTI_SIDE: &str =
    "pre\nside-top\nmid1\nmid2\nmid3\nmid4\nmid5\nmid6\nside-bot\npost\n";
const MULTIS_MID: &str = "mid1\nmid2\nmid3\nmid4\nmid5\nmid6\n";

/// Modify/delete: main (ours) deletes f.txt, side (theirs) modifies it.
/// The working file has no markers, so the parsed document has no regions.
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
    let node = write_store(&root);
    Fixture { root, node }
}

/// Binary content conflict on f.txt (NUL bytes on both sides).
fn make_git_binary_fixture(name: &str) -> Fixture {
    let root = unique_root(name);
    git(&root, &["init", "--initial-branch=main", "."]);
    write_at(&root, "f.txt", "base\n");
    git(&root, &["add", "-A"]);
    git(&root, &["commit", "-m", "base"]);
    git(&root, &["checkout", "-b", "side"]);
    write_at(&root, "f.txt", "theirs\0side\n");
    git(&root, &["add", "-A"]);
    git(&root, &["commit", "-m", "side"]);
    git(&root, &["checkout", "main"]);
    write_at(&root, "f.txt", "ours\0main\n");
    git(&root, &["add", "-A"]);
    git(&root, &["commit", "-m", "main"]);
    assert!(
        !git_may_fail(&root, &["merge", "side"]),
        "fixture merge must conflict (binary)"
    );
    let node = write_store(&root);
    Fixture { root, node }
}

/// Real jj conflict: diverge `files[i].2.len()` children of a base commit,
/// side `s` rewriting each file to `files[i].2[s]`; merge them into @.
/// `files` are `(path, base, side_texts)`.
fn make_jj_custom_fixture(
    name: &str,
    files: &[(&str, &str, &[&str])],
) -> Fixture {
    assert!(!files.is_empty());
    let sides = files[0].2.len();
    assert!((2..=3).contains(&sides), "fixture supports 2 or 3 sides");
    for (_, _, texts) in files {
        assert_eq!(texts.len(), sides, "every file needs one text per side");
    }
    let root = unique_root(name);
    jj(&root, &["git", "init", "."]);
    for (path, base, _) in files {
        write_at(&root, path, base);
    }
    jj(&root, &["describe", "-m", "base"]);
    let labels: Vec<&str> = ["A", "B", "C"][..sides].to_vec();
    for (index, label) in labels.iter().enumerate() {
        if index == 0 {
            jj(&root, &["new", "-m", label]);
        } else {
            jj(&root, &["new", "@-", "-m", label]);
        }
        for (path, _, texts) in files {
            write_at(&root, path, texts[index]);
        }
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

fn load_doc(root: &Path, backend: Backend, path: &str) -> ConflictDocument {
    let pv = path_var();
    conflicts::load(root, backend, pv.as_os_str(), path)
        .unwrap_or_else(|refusal| panic!("load {path} from {root:?}: {refusal}"))
}

fn synthetic_doc(
    raw: Option<&str>,
    kind: ConflictContentKind,
    regions: Vec<ConflictRegion>,
) -> ConflictDocument {
    ConflictDocument {
        path: "f.txt".to_string(),
        backend: Backend::Git,
        base: None,
        sides: Vec::new(),
        raw: raw.map(str::to_string),
        kind,
        regions,
    }
}

fn region(base: Option<&str>, sides: &[&str]) -> ConflictRegion {
    ConflictRegion {
        base: base.map(str::to_string),
        sides: sides.iter().map(|s| s.to_string()).collect(),
    }
}

fn expect_resolve_err(
    result: Result<Vec<u8>, deccy::refusal::Refusal>,
    ctx: &str,
) -> String {
    match result {
        Ok(bytes) => panic!(
            "{ctx}: expected Err, got Ok({:?})",
            String::from_utf8_lossy(&bytes)
        ),
        Err(refusal) => refusal.to_string(),
    }
}

fn assert_incomplete_message(message: &str, ctx: &str) {
    let lower = message.to_lowercase();
    assert!(
        lower.contains("incomplete") || lower.contains("region count"),
        "{ctx}: refusal must mention incomplete choices / region count, got {message:?}"
    );
}

// ---------------------------------------------------------------------------
// 1. Pure git merge-style single region.

// ---------------------------------------------------------------------------

#[test]
fn git_merge_style_single_region_choices_exact_and_base_invalid() {
    if !git_available() {
        println!("skip: git");
        return;
    }
    let fixture = make_git_fixture(
        "pure-git-single",
        &[("f.txt", SINGLE_BASE, SINGLE_OURS, SINGLE_THEIRS)],
        false,
    );
    let doc = load_doc(fixture.path(), Backend::Git, "f.txt");
    assert_eq!(doc.kind, ConflictContentKind::Text, "doc kind: {doc:?}");
    assert!(
        conflicts::region_choices_needed(&doc),
        "a text doc with regions must need region choices"
    );
    assert_eq!(doc.regions.len(), 1, "one conflict region: {:?}", doc.regions);
    assert_eq!(
        doc.regions[0].sides,
        vec!["ours line\n".to_string(), "theirs line\n".to_string()],
        "region sides from the merge markers"
    );
    assert_eq!(
        doc.regions[0].base, None,
        "merge-style markers carry no base: {:?}",
        doc.regions[0]
    );

    assert_eq!(
        conflicts::resolve_regions(&doc, &[Some(RegionChoice::Side(0))])
            .expect("Side(0) must resolve"),
        SINGLE_OURS.as_bytes(),
        "Side(0) = pre + ours + post, exact bytes"
    );
    assert_eq!(
        conflicts::resolve_regions(&doc, &[Some(RegionChoice::Side(1))])
            .expect("Side(1) must resolve"),
        SINGLE_THEIRS.as_bytes(),
        "Side(1) = pre + theirs + post, exact bytes"
    );
    assert_eq!(
        conflicts::resolve_regions(&doc, &[Some(RegionChoice::Both)])
            .expect("Both must resolve"),
        b"pre\nours line\ntheirs line\npost\n",
        "Both = side 0 text followed by side 1 text, common text preserved"
    );

    let refusal = expect_resolve_err(
        conflicts::resolve_regions(&doc, &[Some(RegionChoice::Base)]),
        "Base with no base in the region",
    );
    assert!(
        refusal.to_lowercase().contains("base"),
        "Base-without-base refusal must name the base: {refusal:?}"
    );
}

#[test]
fn crlf_and_no_final_newline_preserved_exactly() {
    // Synthetic but parsed-shape doc: resolve_regions must preserve common
    // text byte-for-byte, including CRLF line endings and a final line
    // without a newline.
    let raw = "pre\r\n<<<<<<< HEAD\r\nours\r\n=======\r\ntheirs\r\n>>>>>>> side\r\npost";
    let doc = synthetic_doc(
        Some(raw),
        ConflictContentKind::Text,
        vec![region(None, &["ours\r\n", "theirs\r\n"])],
    );
    assert!(conflicts::region_choices_needed(&doc));
    assert_eq!(
        conflicts::resolve_regions(&doc, &[Some(RegionChoice::Side(0))])
            .expect("crlf Side(0)"),
        b"pre\r\nours\r\npost",
        "CRLF before/after the block and the unterminated final line survive"
    );
    assert_eq!(
        conflicts::resolve_regions(&doc, &[Some(RegionChoice::Both)])
            .expect("crlf Both"),
        b"pre\r\nours\r\ntheirs\r\npost",
        "Both concatenates the CRLF side texts verbatim"
    );

    // LF-only file whose last line has no newline.
    let raw = "pre\n<<<<<<< HEAD\nours\n=======\ntheirs\n>>>>>>> side\npost";
    let doc = synthetic_doc(
        Some(raw),
        ConflictContentKind::Text,
        vec![region(None, &["ours\n", "theirs\n"])],
    );
    assert_eq!(
        conflicts::resolve_regions(&doc, &[Some(RegionChoice::Side(1))])
            .expect("Side(1) no final newline"),
        b"pre\ntheirs\npost",
        "no trailing newline may be invented"
    );
}

// ---------------------------------------------------------------------------
// 2. Pure git multi-region (merge-style and diff3).

// ---------------------------------------------------------------------------

#[test]
fn git_merge_style_multi_region_mixed_choices_exact() {
    if !git_available() {
        println!("skip: git");
        return;
    }
    let fixture = make_git_fixture(
        "pure-git-multi",
        &[("f.txt", MULTI_BASE, MULTI_MAIN, MULTI_SIDE)],
        false,
    );
    let doc = load_doc(fixture.path(), Backend::Git, "f.txt");
    assert_eq!(doc.regions.len(), 2, "two conflict blocks: {:?}", doc.raw);
    assert_eq!(
        doc.regions[0].sides,
        vec!["main-top\n".to_string(), "side-top\n".to_string()]
    );
    assert_eq!(
        doc.regions[1].sides,
        vec!["main-bot\n".to_string(), "side-bot\n".to_string()]
    );

    let mixed = conflicts::resolve_regions(
        &doc,
        &[Some(RegionChoice::Side(1)), Some(RegionChoice::Side(0))],
    )
    .expect("mixed per-region choices must resolve");
    assert_eq!(
        mixed,
        format!("pre\nside-top\n{MULTIS_MID}main-bot\npost\n").as_bytes(),
        "per-region sides differ; common text between blocks is preserved"
    );

    let both_first = conflicts::resolve_regions(
        &doc,
        &[Some(RegionChoice::Both), Some(RegionChoice::Side(0))],
    )
    .expect("Both in region 0 must resolve");
    assert_eq!(
        both_first,
        format!("pre\nmain-top\nside-top\n{MULTIS_MID}main-bot\npost\n").as_bytes(),
        "Both expands only its own region"
    );

    let both_second = conflicts::resolve_regions(
        &doc,
        &[Some(RegionChoice::Side(0)), Some(RegionChoice::Both)],
    )
    .expect("Both in region 1 must resolve");
    assert_eq!(
        both_second,
        format!("pre\nmain-top\n{MULTIS_MID}main-bot\nside-bot\npost\n").as_bytes()
    );

    let ours_everywhere = conflicts::resolve_regions(
        &doc,
        &[Some(RegionChoice::Side(0)), Some(RegionChoice::Side(0))],
    )
    .expect("ours everywhere must resolve");
    assert_eq!(ours_everywhere, MULTI_MAIN.as_bytes(), "whole-file ours reconstruction");
}

#[test]
fn git_diff3_multi_region_base_choice_exact() {
    if !git_available() {
        println!("skip: git");
        return;
    }
    let fixture = make_git_fixture(
        "pure-git-diff3-multi",
        &[("f.txt", MULTI_BASE, MULTI_MAIN, MULTI_SIDE)],
        true,
    );
    let doc = load_doc(fixture.path(), Backend::Git, "f.txt");
    assert_eq!(doc.regions.len(), 2, "two diff3 blocks: {:?}", doc.raw);
    assert_eq!(doc.regions[0].base.as_deref(), Some("base-top\n"));
    assert_eq!(doc.regions[1].base.as_deref(), Some("base-bot\n"));

    let mixed = conflicts::resolve_regions(
        &doc,
        &[Some(RegionChoice::Side(1)), Some(RegionChoice::Base)],
    )
    .expect("diff3 mixed Side/Base must resolve");
    assert_eq!(
        mixed,
        format!("pre\nside-top\n{MULTIS_MID}base-bot\npost\n").as_bytes(),
        "Base inserts the diff3 base text of its region only"
    );

    let base_everywhere = conflicts::resolve_regions(
        &doc,
        &[Some(RegionChoice::Base), Some(RegionChoice::Base)],
    )
    .expect("base everywhere must resolve");
    assert_eq!(
        base_everywhere,
        MULTI_BASE.as_bytes(),
        "choosing Base in every region reconstructs the base file"
    );
}

// ---------------------------------------------------------------------------
// 3. Pure jj (2-sided single + multi-block, 3-sided).

// ---------------------------------------------------------------------------

#[test]
fn jj_two_sided_single_region_choices_exact() {
    if !jj_available() {
        println!("skip: jj");
        return;
    }
    let fixture = make_jj_custom_fixture(
        "pure-jj-two",
        &[(
            "f.txt",
            "pre\nbase\npost\n",
            &["pre\nA\npost\n", "pre\nB\npost\n"],
        )],
    );
    let doc = load_doc(fixture.path(), Backend::Jj, "f.txt");
    assert_eq!(doc.kind, ConflictContentKind::Text, "doc kind: {doc:?}");
    assert!(conflicts::region_choices_needed(&doc));
    assert_eq!(doc.regions.len(), 1, "one jj block: {:?}", doc.raw);
    assert_eq!(
        doc.regions[0].sides,
        vec!["A\n".to_string(), "B\n".to_string()],
        "jj region sides are the reconstructed side texts, not the diff/materialization"
    );
    assert_eq!(
        doc.regions[0].base.as_deref(),
        Some("base\n"),
        "jj region base comes from the diff-from hunk"
    );

    assert_eq!(
        conflicts::resolve_regions(&doc, &[Some(RegionChoice::Side(0))]).expect("jj Side(0)"),
        b"pre\nA\npost\n"
    );
    assert_eq!(
        conflicts::resolve_regions(&doc, &[Some(RegionChoice::Side(1))]).expect("jj Side(1)"),
        b"pre\nB\npost\n"
    );
    let both = conflicts::resolve_regions(&doc, &[Some(RegionChoice::Both)]).expect("jj Both");
    assert_eq!(both, b"pre\nA\nB\npost\n", "jj Both = side 0 then side 1");
    assert_eq!(
        conflicts::resolve_regions(&doc, &[Some(RegionChoice::Base)]).expect("jj Base"),
        b"pre\nbase\npost\n",
        "jj Base inserts the base hunk text"
    );
    assert!(
        !String::from_utf8_lossy(&both).contains("<<<<<<<"),
        "merged result must not carry jj materialization markers"
    );
}

#[test]
fn jj_two_sided_multi_block_mixed_choices_exact() {
    if !jj_available() {
        println!("skip: jj");
        return;
    }
    let fixture = make_jj_custom_fixture(
        "pure-jj-multi",
        &[(
            "f.txt",
            MULTI_BASE,
            &[
                "pre\nA-top\nmid1\nmid2\nmid3\nmid4\nmid5\nmid6\nA-bot\npost\n",
                "pre\nB-top\nmid1\nmid2\nmid3\nmid4\nmid5\nmid6\nB-bot\npost\n",
            ],
        )],
    );
    let doc = load_doc(fixture.path(), Backend::Jj, "f.txt");
    assert_eq!(doc.regions.len(), 2, "two jj blocks: {:?}", doc.raw);
    assert_eq!(doc.regions[0].sides, vec!["A-top\n".to_string(), "B-top\n".to_string()]);
    assert_eq!(doc.regions[1].sides, vec!["A-bot\n".to_string(), "B-bot\n".to_string()]);
    assert_eq!(doc.regions[0].base.as_deref(), Some("base-top\n"));
    assert_eq!(doc.regions[1].base.as_deref(), Some("base-bot\n"));

    let mixed = conflicts::resolve_regions(
        &doc,
        &[Some(RegionChoice::Side(1)), Some(RegionChoice::Side(0))],
    )
    .expect("jj multi mixed must resolve");
    assert_eq!(
        mixed,
        format!("pre\nB-top\n{MULTIS_MID}A-bot\npost\n").as_bytes(),
        "both jj blocks replaced by reconstructed side text; middle common text preserved"
    );

    let mixed_base = conflicts::resolve_regions(
        &doc,
        &[Some(RegionChoice::Both), Some(RegionChoice::Base)],
    )
    .expect("jj multi Both/Base must resolve");
    assert_eq!(
        mixed_base,
        format!("pre\nA-top\nB-top\n{MULTIS_MID}base-bot\npost\n").as_bytes()
    );
    let text = String::from_utf8_lossy(&mixed_base);
    assert!(
        !text.contains("<<<<<<<") && !text.contains("%%%%%%%") && !text.contains("diff from"),
        "no jj diff/materialization scaffolding may leak into the result: {text:?}"
    );
}

#[test]
fn jj_three_sided_choices_and_both_exact() {
    if !jj_available() {
        println!("skip: jj");
        return;
    }
    let fixture = make_jj_custom_fixture(
        "pure-jj-three",
        &[(
            "f.txt",
            "pre\nbase\npost\n",
            &[
                "pre\nA-only\npost\n",
                "pre\nB-only\npost\n",
                "pre\nC-only\npost\n",
            ],
        )],
    );
    let doc = load_doc(fixture.path(), Backend::Jj, "f.txt");
    assert_eq!(doc.regions.len(), 1, "one jj block: {:?}", doc.raw);
    assert_eq!(doc.regions[0].sides.len(), 3, "3-sided region: {:?}", doc.regions[0]);
    assert_eq!(
        doc.regions[0].sides,
        vec!["A-only\n".to_string(), "B-only\n".to_string(), "C-only\n".to_string()]
    );

    assert_eq!(
        conflicts::resolve_regions(&doc, &[Some(RegionChoice::Side(2))]).expect("jj Side(2)"),
        b"pre\nC-only\npost\n",
        "the third side is addressable by index"
    );
    assert_eq!(
        conflicts::resolve_regions(&doc, &[Some(RegionChoice::Side(1))]).expect("jj Side(1)"),
        b"pre\nB-only\npost\n"
    );
    assert_eq!(
        conflicts::resolve_regions(&doc, &[Some(RegionChoice::Both)]).expect("jj Both 3-sided"),
        b"pre\nA-only\nB-only\npost\n",
        "Both is defined as side 0 + side 1 even for 3-sided regions"
    );
    assert_eq!(
        conflicts::resolve_regions(&doc, &[Some(RegionChoice::Base)]).expect("jj Base 3-sided"),
        b"pre\nbase\npost\n"
    );
}

// ---------------------------------------------------------------------------
// 4. Pure invalid inputs and the predicate.

// ---------------------------------------------------------------------------

#[test]
fn region_choices_needed_predicate() {
    let with_region = vec![region(None, &["a\n", "b\n"])];
    assert!(
        conflicts::region_choices_needed(&synthetic_doc(
            Some("x\n"),
            ConflictContentKind::Text,
            with_region.clone(),
        )),
        "Text + non-empty regions needs choices"
    );
    assert!(
        !conflicts::region_choices_needed(&synthetic_doc(
            Some("x\n"),
            ConflictContentKind::Text,
            Vec::new(),
        )),
        "Text with no regions needs no choices"
    );
    assert!(
        !conflicts::region_choices_needed(&synthetic_doc(
            Some("x\n"),
            ConflictContentKind::Binary,
            with_region.clone(),
        )),
        "Binary never needs choices"
    );
    assert!(
        !conflicts::region_choices_needed(&synthetic_doc(
            None,
            ConflictContentKind::TooLarge,
            with_region,
        )),
        "TooLarge never needs choices"
    );
}

#[test]
fn resolve_regions_invalid_choices_and_docs_err() {
    if !git_available() {
        println!("skip: git");
        return;
    }
    let fixture = make_git_fixture(
        "pure-invalid",
        &[("f.txt", SINGLE_BASE, SINGLE_OURS, SINGLE_THEIRS)],
        false,
    );
    let doc = load_doc(fixture.path(), Backend::Git, "f.txt");
    assert_eq!(doc.regions.len(), 1);

    // Wrong length (too few / too many).
    assert_incomplete_message(
        &expect_resolve_err(conflicts::resolve_regions(&doc, &[]), "empty choices"),
        "empty choices",
    );
    assert_incomplete_message(
        &expect_resolve_err(
            conflicts::resolve_regions(
                &doc,
                &[Some(RegionChoice::Side(0)), Some(RegionChoice::Side(0))],
            ),
            "too many choices",
        ),
        "too many choices",
    );
    // A None slot.
    assert_incomplete_message(
        &expect_resolve_err(conflicts::resolve_regions(&doc, &[None]), "None choice"),
        "None choice",
    );
    // Invalid side indexes.
    let bad_side = expect_resolve_err(
        conflicts::resolve_regions(&doc, &[Some(RegionChoice::Side(2))]),
        "Side(2) on a 2-sided region",
    );
    assert!(
        bad_side.to_lowercase().contains("side"),
        "invalid-side refusal must name the side: {bad_side:?}"
    );
    expect_resolve_err(
        conflicts::resolve_regions(&doc, &[Some(RegionChoice::Side(99))]),
        "Side(99)",
    );

    // Missing raw.
    let mut no_raw = doc.clone();
    no_raw.raw = None;
    expect_resolve_err(
        conflicts::resolve_regions(&no_raw, &[Some(RegionChoice::Side(0))]),
        "doc with raw=None",
    );

    // No regions at all (choices may not invent a merge).
    let mut no_regions = doc.clone();
    no_regions.regions = Vec::new();
    expect_resolve_err(conflicts::resolve_regions(&no_regions, &[]), "empty regions");
    expect_resolve_err(
        conflicts::resolve_regions(&no_regions, &[Some(RegionChoice::Side(0))]),
        "empty regions with a choice",
    );

    // Non-text kind, even with regions present.
    let mut binary = doc.clone();
    binary.kind = ConflictContentKind::Binary;
    expect_resolve_err(
        conflicts::resolve_regions(&binary, &[Some(RegionChoice::Side(0))]),
        "binary doc",
    );
    let mut too_large = doc.clone();
    too_large.kind = ConflictContentKind::TooLarge;
    expect_resolve_err(
        conflicts::resolve_regions(&too_large, &[Some(RegionChoice::Side(0))]),
        "too-large doc",
    );

    // Raw/regions not safely alignable: region text absent from raw.
    let unalignable = synthetic_doc(
        Some(SINGLE_OURS),
        ConflictContentKind::Text,
        vec![region(None, &["zzz\n", "yyy\n"])],
    );
    expect_resolve_err(
        conflicts::resolve_regions(&unalignable, &[Some(RegionChoice::Side(0))]),
        "regions not present in raw",
    );

    // Raw with no markers while regions claim a block.
    let markerless = synthetic_doc(
        Some("plain\ntext\nwith\nno\nmarkers\n"),
        ConflictContentKind::Text,
        vec![region(None, &["ours\n", "theirs\n"])],
    );
    expect_resolve_err(
        conflicts::resolve_regions(&markerless, &[Some(RegionChoice::Side(0))]),
        "markerless raw with regions",
    );
}

// ---------------------------------------------------------------------------
// Headless window plumbing (mirrors conflict_management_tests).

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

fn paths_contain(paths: &[String], needle: &str) -> bool {
    paths.iter().any(|p| p.contains(needle))
}

fn has_take_side(paths: &[String], index: usize) -> bool {
    let debug = format!("NamedInteger(\"conflict-take-side\", {index})");
    let display = format!("conflict-take-side-{index}");
    paths
        .iter()
        .any(|path| path.contains(&debug) || path.contains(&display))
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

fn select_f_git(cx: &mut gpui::VisualTestContext, view: &gpui::Entity<AppView>) {
    view.update(cx, |view, cx| {
        view.toggle_conflicts(cx);
        view.select_conflict("f.txt", cx);
    });
    draw(cx);
}

/// Candidate element ids for a per-region side button. GPUI has no
/// 3-tuple ElementId, so green may encode `(region, side)` as a named
/// child, a prefixed name + integer, a single combined name, or a packed
/// integer; accept any of them (the contract pins the stable name prefix
/// `conflict-region-side` with region and side recoverable from the id).
fn region_side_candidates(region_index: usize, side_index: usize) -> Vec<gpui::ElementId> {
    vec![
        gpui::ElementId::NamedChild(
            std::sync::Arc::new(gpui::ElementId::NamedInteger(
                "conflict-region-side".into(),
                region_index as u64,
            )),
            format!("{side_index}").into(),
        ),
        gpui::ElementId::NamedInteger(
            format!("conflict-region-side-{region_index}").into(),
            side_index as u64,
        ),
        gpui::ElementId::Name(
            format!("conflict-region-side-{region_index}-{side_index}").into(),
        ),
        gpui::ElementId::NamedInteger(
            "conflict-region-side".into(),
            (region_index * 100 + side_index) as u64,
        ),
        gpui::ElementId::NamedInteger(
            "conflict-region-side".into(),
            (region_index * 10 + side_index) as u64,
        ),
        gpui::ElementId::NamedChild(
            std::sync::Arc::new(gpui::ElementId::Name("conflict-region-side".into())),
            format!("{region_index}-{side_index}").into(),
        ),
    ]
}

fn region_tool_candidates(name: &str, region_index: usize) -> Vec<gpui::ElementId> {
    vec![
        gpui::ElementId::NamedInteger(name.into(), region_index as u64),
        gpui::ElementId::Name(format!("{name}-{region_index}").into()),
        gpui::ElementId::NamedChild(
            std::sync::Arc::new(gpui::ElementId::Name(name.into())),
            format!("{region_index}").into(),
        ),
    ]
}

/// Click the first candidate id that is actually rendered; false if none.
fn click_first_present(
    cx: &mut gpui::VisualTestContext,
    candidates: &[gpui::ElementId],
) -> bool {
    draw(cx);
    for candidate in candidates {
        let found = cx.update(|window, _| {
            use gpui::test::TestWindowExt as _;
            window.try_find(candidate.clone()).is_some()
        });
        if found {
            cx.update(|window, app| {
                use gpui::test::TestWindowExt as _;
                window.click(candidate.clone(), app);
            });
            draw(cx);
            return true;
        }
    }
    false
}

fn click_region_side(
    cx: &mut gpui::VisualTestContext,
    region_index: usize,
    side_index: usize,
) -> bool {
    click_first_present(cx, &region_side_candidates(region_index, side_index))
}
fn click_region_both(cx: &mut gpui::VisualTestContext, region_index: usize) -> bool {
    click_first_present(
        cx,
        &region_tool_candidates("conflict-region-both", region_index),
    )
}
fn click_region_base(cx: &mut gpui::VisualTestContext, region_index: usize) -> bool {
    click_first_present(
        cx,
        &region_tool_candidates("conflict-region-base", region_index),
    )
}

// ---------------------------------------------------------------------------
// 5. State: select initializes, set_choice updates/guards, apply resolves.

// ---------------------------------------------------------------------------

#[test]
fn conflict_view_default_has_empty_region_choices() {
    let view = ConflictView::default();
    assert!(
        view.region_choices.is_empty(),
        "default region choices must be empty: {:?}",
        view.region_choices
    );
}

#[gpui::test]
fn git_select_initializes_choices_set_choice_updates_and_ignores_oob(
    cx: &mut gpui::TestAppContext,
) {
    if !git_available() {
        println!("skip: git");
        return;
    }
    init(cx);
    let fixture = make_git_fixture(
        "state-init",
        &[("f.txt", SINGLE_BASE, SINGLE_OURS, SINGLE_THEIRS)],
        false,
    );
    let (view, mut cx) = conflict_window(cx, fixture.root.clone());
    draw(&mut cx);
    select_f_git(&mut cx, &view);

    view.read_with(cx, |view: &AppView, _| {
        let doc = view.conflict_view.document.as_ref().expect("document loaded");
        assert_eq!(doc.regions.len(), 1);
        assert_eq!(
            view.conflict_view.region_choices,
            vec![None],
            "selecting a text doc must initialize one None per region"
        );
    });

    // Valid set updates the slot and clears error + notice.
    view.update(cx, |view, cx| {
        view.conflict_view.error = Some("stale error".to_string());
        view.conflict_view.notice = Some("stale notice".to_string());
        view.set_conflict_region_choice(0, Some(RegionChoice::Side(1)), cx);
    });
    view.read_with(cx, |view: &AppView, _| {
        assert_eq!(
            view.conflict_view.region_choices,
            vec![Some(RegionChoice::Side(1))],
            "valid set_conflict_region_choice must store the choice"
        );
        assert_eq!(view.conflict_view.error, None, "setting a choice clears the error");
        assert_eq!(view.conflict_view.notice, None, "setting a choice clears the notice");
    });

    // Out-of-range indexes are ignored (no panic, no change).
    view.update(cx, |view, cx| {
        view.set_conflict_region_choice(99, Some(RegionChoice::Both), cx);
        view.set_conflict_region_choice(1, Some(RegionChoice::Side(0)), cx);
    });
    view.read_with(cx, |view: &AppView, _| {
        assert_eq!(
            view.conflict_view.region_choices,
            vec![Some(RegionChoice::Side(1))],
            "out-of-range set_conflict_region_choice must leave choices untouched"
        );
    });

    // Clearing a slot with None works.
    view.update(cx, |view, cx| {
        view.set_conflict_region_choice(0, None, cx);
    });
    view.read_with(cx, |view: &AppView, _| {
        assert_eq!(view.conflict_view.region_choices, vec![None]);
    });
}

#[gpui::test]
fn git_apply_regions_both_resolves_exact_and_settles(cx: &mut gpui::TestAppContext) {
    if !git_available() {
        println!("skip: git");
        return;
    }
    init(cx);
    let fixture = make_git_fixture(
        "apply-both",
        &[("f.txt", SINGLE_BASE, SINGLE_OURS, SINGLE_THEIRS)],
        false,
    );
    let (view, mut cx) = conflict_window(cx, fixture.root.clone());
    draw(&mut cx);
    select_f_git(&mut cx, &view);
    let before = fixture.read("f.txt");

    // Apply exists but is disabled until every region has a choice:
    // clicking it now must not write anything.
    let paths = rendered_paths(&mut cx);
    assert!(
        paths_contain(&paths, "conflict-apply-regions"),
        "workspace must render the apply-regions button for a region doc: {paths:?}"
    );
    assert!(
        !paths_contain(&paths, "conflict-region-preview"),
        "no merged preview may show before every region is chosen: {paths:?}"
    );
    cx.update(|window, cx| {
        use gpui::test::TestWindowExt as _;
        window.click("conflict-apply-regions", cx);
    });
    assert_eq!(
        fixture.read("f.txt"),
        before,
        "clicking the disabled apply button must not write"
    );
    view.read_with(cx, |view: &AppView, _| {
        assert_eq!(view.conflict_view.region_choices, vec![None]);
    });

    // Choose Both, preview appears, apply writes synchronously.
    view.update(cx, |view, cx| {
        view.set_conflict_region_choice(0, Some(RegionChoice::Both), cx);
    });
    draw(&mut cx);
    let paths = rendered_paths(&mut cx);
    assert!(
        paths_contain(&paths, "conflict-region-preview"),
        "merged preview must show once every region has a choice: {paths:?}"
    );

    view.update(cx, |view, cx| view.apply_conflict_regions(cx));
    assert_eq!(
        fixture.read("f.txt"),
        b"pre\nours line\ntheirs line\npost\n",
        "apply_conflict_regions must synchronously write the exact merged bytes"
    );
    assert_eq!(git_unmerged(fixture.path(), "f.txt"), "", "merged file must be staged");

    settle(&mut cx);
    view.read_with(cx, |view: &AppView, _| {
        assert!(view.conflict_view.open, "conflict mode stays open after resolving the only conflict");
        assert_eq!(view.conflict_view.selected, None, "selection clears after reload/reconcile");
        assert_eq!(view.conflict_view.document, None);
        assert!(
            view.conflict_view.region_choices.is_empty(),
            "region choices clear with the resolved selection: {:?}",
            view.conflict_view.region_choices
        );
        assert_eq!(view.conflict_view.error, None);
        let notice = view
            .conflict_view
            .notice
            .as_deref()
            .expect("resolved notice after apply + reload");
        assert!(
            notice.contains("resolved") && notice.contains("f.txt"),
            "notice: {notice:?}"
        );
        assert!(conflict_paths(view).is_empty(), "no conflicts remain");
    });
}

// ---------------------------------------------------------------------------
// 6. Multi-region apply (git and jj).

// ---------------------------------------------------------------------------

#[gpui::test]
fn git_multi_region_apply_mixed_sides_resolves(cx: &mut gpui::TestAppContext) {
    if !git_available() {
        println!("skip: git");
        return;
    }
    init(cx);
    let fixture = make_git_fixture(
        "apply-git-multi",
        &[("f.txt", MULTI_BASE, MULTI_MAIN, MULTI_SIDE)],
        false,
    );
    let (view, mut cx) = conflict_window(cx, fixture.root.clone());
    draw(&mut cx);
    select_f_git(&mut cx, &view);

    view.read_with(cx, |view: &AppView, _| {
        let doc = view.conflict_view.document.as_ref().expect("document loaded");
        assert_eq!(doc.regions.len(), 2);
        assert_eq!(
            view.conflict_view.region_choices,
            vec![None, None],
            "two regions initialize two None slots"
        );
    });

    // One region chosen is not enough: apply must refuse without writing.
    view.update(cx, |view, cx| {
        view.set_conflict_region_choice(0, Some(RegionChoice::Side(1)), cx);
        view.apply_conflict_regions(cx);
    });
    view.read_with(cx, |view: &AppView, _| {
        assert!(
            view.conflict_view.error.is_some(),
            "apply with a region still unchosen must set an error"
        );
        assert_eq!(view.conflict_view.notice, None);
    });
    assert!(
        fixture.read_text("f.txt").contains("<<<<<<<"),
        "incomplete multi-region apply must leave the conflicted file untouched"
    );

    view.update(cx, |view, cx| {
        view.set_conflict_region_choice(1, Some(RegionChoice::Both), cx);
        view.apply_conflict_regions(cx);
    });
    let expected = format!("pre\nside-top\n{MULTIS_MID}main-bot\nside-bot\npost\n");
    assert_eq!(
        fixture.read("f.txt"),
        expected.as_bytes(),
        "mixed per-region apply writes the exact merged file"
    );
    assert_eq!(git_unmerged(fixture.path(), "f.txt"), "");

    settle(&mut cx);
    view.read_with(cx, |view: &AppView, _| {
        assert!(view.conflict_view.open);
        assert_eq!(view.conflict_view.selected, None);
        assert!(view.conflict_view.region_choices.is_empty());
        assert_eq!(view.conflict_view.error, None);
        let notice = view.conflict_view.notice.as_deref().expect("resolved notice");
        assert!(notice.contains("resolved") && notice.contains("f.txt"), "notice: {notice:?}");
    });
}

#[gpui::test]
fn jj_multi_region_apply_mixed_sides_resolves(cx: &mut gpui::TestAppContext) {
    if !jj_available() {
        println!("skip: jj");
        return;
    }
    init(cx);
    let fixture = make_jj_custom_fixture(
        "apply-jj-multi",
        &[(
            "f.txt",
            MULTI_BASE,
            &[
                "pre\nA-top\nmid1\nmid2\nmid3\nmid4\nmid5\nmid6\nA-bot\npost\n",
                "pre\nB-top\nmid1\nmid2\nmid3\nmid4\nmid5\nmid6\nB-bot\npost\n",
            ],
        )],
    );
    let (view, mut cx) = conflict_window(cx, fixture.root.clone());
    draw(&mut cx);
    select_f_git(&mut cx, &view);

    view.read_with(cx, |view: &AppView, _| {
        let doc = view.conflict_view.document.as_ref().expect("jj document loaded");
        assert_eq!(doc.backend, Backend::Jj);
        assert_eq!(doc.regions.len(), 2, "regions: {:?}", doc.regions);
        assert_eq!(view.conflict_view.region_choices, vec![None, None]);
    });

    view.update(cx, |view, cx| {
        view.set_conflict_region_choice(0, Some(RegionChoice::Side(1)), cx);
        view.set_conflict_region_choice(1, Some(RegionChoice::Base), cx);
        view.apply_conflict_regions(cx);
    });
    let expected = format!("pre\nB-top\n{MULTIS_MID}base-bot\npost\n");
    assert_eq!(
        fixture.read("f.txt"),
        expected.as_bytes(),
        "jj multi-region apply writes reconstructed side/base text, not markers"
    );
    assert!(!jj_still_lists(fixture.path(), "f.txt"), "jj must no longer list f.txt");

    settle(&mut cx);
    view.read_with(cx, |view: &AppView, _| {
        assert!(view.conflict_view.open);
        assert_eq!(view.conflict_view.selected, None);
        assert_eq!(view.conflict_view.document, None);
        assert!(view.conflict_view.region_choices.is_empty());
        assert_eq!(view.conflict_view.error, None);
        let notice = view.conflict_view.notice.as_deref().expect("resolved notice");
        assert!(notice.contains("resolved") && notice.contains("f.txt"), "notice: {notice:?}");
        assert!(conflict_paths(view).is_empty());
    });
}

// ---------------------------------------------------------------------------
// 7. Changed-on-disk guard.

// ---------------------------------------------------------------------------

#[gpui::test]
fn changed_on_disk_guard_blocks_apply_and_refreshes(cx: &mut gpui::TestAppContext) {
    if !git_available() {
        println!("skip: git");
        return;
    }
    init(cx);
    let fixture = make_git_fixture(
        "changed-guard",
        &[("f.txt", SINGLE_BASE, SINGLE_OURS, SINGLE_THEIRS)],
        false,
    );
    let (view, mut cx) = conflict_window(cx, fixture.root.clone());
    draw(&mut cx);
    select_f_git(&mut cx, &view);

    view.update(cx, |view, cx| {
        view.set_conflict_region_choice(0, Some(RegionChoice::Both), cx);
    });

    // External edit inside the conflict block: same region count, different
    // raw. The apply-time fresh load must refuse to overwrite it.
    let original = fixture.read_text("f.txt");
    let tampered = original.replace("ours line", "tampered line");
    assert_ne!(tampered, original, "tamper must actually change the file");
    fixture.write("f.txt", &tampered);

    view.update(cx, |view, cx| view.apply_conflict_regions(cx));

    assert_eq!(
        fixture.read("f.txt"),
        tampered.as_bytes(),
        "changed-on-disk guard must not overwrite the external edit"
    );
    assert!(
        !git_unmerged(fixture.path(), "f.txt").is_empty(),
        "the conflict remains after the guarded refusal"
    );
    view.read_with(cx, |view: &AppView, _| {
        assert_eq!(
            view.conflict_view.selected.as_deref(),
            Some("f.txt"),
            "guarded refusal keeps the selection"
        );
        assert_eq!(view.conflict_view.notice, None, "guarded refusal clears the notice");
        let error = view
            .conflict_view
            .error
            .as_deref()
            .expect("changed-on-disk guard must set an error");
        let lower = error.to_lowercase();
        assert!(
            lower.contains("changed") || lower.contains("reload"),
            "guard error must mention the file changed / reload: {error:?}"
        );
        let doc = view
            .conflict_view
            .document
            .as_ref()
            .expect("guard must replace the document with the fresh load");
        assert_eq!(
            doc.raw.as_deref(),
            Some(tampered.as_str()),
            "document must be refreshed from disk: {:?}",
            doc.raw
        );
        assert_eq!(doc.regions.len(), 1, "fresh doc still has one region");
        assert_eq!(
            doc.regions[0].sides[0], "tampered line\n",
            "fresh region text reflects the external edit"
        );
        assert_eq!(
            view.conflict_view.region_choices,
            vec![None],
            "choices reset to all-None for the fresh document"
        );
    });
}

// ---------------------------------------------------------------------------
// 8. Busy guards.

// ---------------------------------------------------------------------------

#[gpui::test]
fn busy_guard_blocks_apply_regions(cx: &mut gpui::TestAppContext) {
    if !git_available() {
        println!("skip: git");
        return;
    }
    init(cx);
    let fixture = make_git_fixture(
        "busy-regions",
        &[("f.txt", SINGLE_BASE, SINGLE_OURS, SINGLE_THEIRS)],
        false,
    );
    let (view, mut cx) = conflict_window(cx, fixture.root.clone());
    draw(&mut cx);
    select_f_git(&mut cx, &view);
    let before = fixture.read("f.txt");

    view.update(cx, |view, cx| {
        view.set_conflict_region_choice(0, Some(RegionChoice::Both), cx);
    });

    // Pending action task.
    view.update(cx, |view, cx| {
        view.action_task = Some(cx.spawn(async move |_this, cx| {
            cx.background_executor().timer(Duration::from_secs(60)).await;
        }));
        view.conflict_view.error = None;
        view.conflict_view.notice = None;
        view.apply_conflict_regions(cx);
    });
    let (task_error, task_selected) = view.read_with(cx, |view: &AppView, _| {
        (
            view.conflict_view.error.clone(),
            view.conflict_view.selected.as_deref() == Some("f.txt"),
        )
    });
    view.update(cx, |view, _| view.action_task = None);
    assert_eq!(fixture.read("f.txt"), before, "busy (action_task) apply must not write");
    assert!(task_selected, "busy apply keeps the selection");
    let task_error = task_error.expect("busy apply must set an error");
    assert!(
        task_error.to_lowercase().contains("busy"),
        "busy apply error must explain the refusal: {task_error:?}"
    );

    // Running agent.
    view.update(cx, |view, cx| {
        view.agent_status = Some(AgentStatus::Running);
        view.conflict_view.error = None;
        view.conflict_view.notice = None;
        view.apply_conflict_regions(cx);
    });
    let agent_error = view.read_with(cx, |view: &AppView, _| view.conflict_view.error.clone());
    view.update(cx, |view, _| view.agent_status = None);
    assert_eq!(fixture.read("f.txt"), before, "busy (agent running) apply must not write");
    let agent_error = agent_error.expect("agent-busy apply must set an error");
    assert!(
        agent_error.to_lowercase().contains("busy"),
        "agent-busy apply error must explain the refusal: {agent_error:?}"
    );
    assert!(
        !git_unmerged(fixture.path(), "f.txt").is_empty(),
        "still conflicted under the busy guards"
    );
}

// ---------------------------------------------------------------------------
// 9. Incomplete/invalid apply refuses without writing.

// ---------------------------------------------------------------------------

#[gpui::test]
fn incomplete_apply_sets_error_without_writing(cx: &mut gpui::TestAppContext) {
    if !git_available() {
        println!("skip: git");
        return;
    }
    init(cx);
    let fixture = make_git_fixture(
        "incomplete-apply",
        &[("f.txt", SINGLE_BASE, SINGLE_OURS, SINGLE_THEIRS)],
        false,
    );
    let (view, mut cx) = conflict_window(cx, fixture.root.clone());
    draw(&mut cx);
    let before = fixture.read("f.txt");

    // No selection yet: same guard family as the other resolution methods.
    view.update(cx, |view, cx| {
        view.toggle_conflicts(cx);
        view.conflict_view.error = None;
        view.conflict_view.notice = None;
        view.apply_conflict_regions(cx);
    });
    view.read_with(cx, |view: &AppView, _| {
        assert!(
            view.conflict_view.error.is_some(),
            "apply with no selection must set an error"
        );
        assert_eq!(view.conflict_view.notice, None);
    });
    assert_eq!(fixture.read("f.txt"), before);

    view.update(cx, |view, cx| view.select_conflict("f.txt", cx));

    // All-None choices.
    view.update(cx, |view, cx| view.apply_conflict_regions(cx));
    view.read_with(cx, |view: &AppView, _| {
        let error = view.conflict_view.error.as_deref().expect("incomplete apply error");
        let lower = error.to_lowercase();
        assert!(
            lower.contains("incomplete") || lower.contains("region") || lower.contains("choose"),
            "incomplete apply error must explain: {error:?}"
        );
        assert_eq!(view.conflict_view.notice, None);
        assert_eq!(view.conflict_view.selected.as_deref(), Some("f.txt"));
    });
    assert_eq!(fixture.read("f.txt"), before, "incomplete apply must not write");

    // Wrong-length choices vector.
    view.update(cx, |view, cx| {
        view.conflict_view.region_choices = Vec::new();
        view.conflict_view.error = None;
        view.apply_conflict_regions(cx);
    });
    view.read_with(cx, |view: &AppView, _| {
        assert!(view.conflict_view.error.is_some(), "wrong-length choices must error");
        assert_eq!(view.conflict_view.notice, None);
    });
    assert_eq!(fixture.read("f.txt"), before);

    // Invalid side index choice.
    view.update(cx, |view, cx| {
        view.conflict_view.region_choices = vec![Some(RegionChoice::Side(99))];
        view.conflict_view.error = None;
        view.apply_conflict_regions(cx);
    });
    view.read_with(cx, |view: &AppView, _| {
        assert!(view.conflict_view.error.is_some(), "invalid side choice must error");
        assert_eq!(view.conflict_view.notice, None);
    });
    assert_eq!(fixture.read("f.txt"), before, "invalid-choice apply must not write");
    assert!(
        !git_unmerged(fixture.path(), "f.txt").is_empty(),
        "still conflicted after every refused apply"
    );
}

// ---------------------------------------------------------------------------
// 10. UI rendering + button clicks.

// ---------------------------------------------------------------------------

#[gpui::test]
fn ui_region_buttons_clicks_update_choices_preview_and_apply_resolves(
    cx: &mut gpui::TestAppContext,
) {
    use gpui::test::TestWindowExt as _;
    if !git_available() {
        println!("skip: git");
        return;
    }
    init(cx);
    // diff3 so the base button exists for this region.
    let fixture = make_git_fixture(
        "ui-region-clicks",
        &[("f.txt", SINGLE_BASE, SINGLE_OURS, SINGLE_THEIRS)],
        true,
    );
    let (view, mut cx) = conflict_window(cx, fixture.root.clone());
    draw(&mut cx);
    select_f_git(&mut cx, &view);

    view.read_with(cx, |view: &AppView, _| {
        let doc = view.conflict_view.document.as_ref().expect("document loaded");
        assert_eq!(doc.regions.len(), 1);
        assert!(doc.regions[0].base.is_some(), "diff3 region carries a base");
        assert_eq!(view.conflict_view.region_choices, vec![None]);
    });

    let paths = rendered_paths(&mut cx);
    for needle in [
        "conflict-region-side",
        "conflict-region-both",
        "conflict-region-base",
        "conflict-apply-regions",
    ] {
        assert!(
            paths_contain(&paths, needle),
            "workspace must render {needle:?} for a region doc: {paths:?}"
        );
    }
    // Existing whole-side UI remains alongside the region section.
    assert!(has_take_side(&paths, 0), "take-side 0 still rendered: {paths:?}");
    assert!(has_take_side(&paths, 1), "take-side 1 still rendered: {paths:?}");
    assert!(
        paths_contain(&paths, "conflict-mark-resolved"),
        "mark-resolved still rendered: {paths:?}"
    );
    assert!(
        !paths_contain(&paths, "conflict-region-preview"),
        "no preview before every region is chosen: {paths:?}"
    );

    // Click side 2 (index 1) for region 0.
    assert!(
        click_region_side(&mut cx, 0, 1),
        "region side button (region 0, side 1) must be rendered and clickable"
    );
    view.read_with(cx, |view: &AppView, _| {
        assert_eq!(
            view.conflict_view.region_choices,
            vec![Some(RegionChoice::Side(1))],
            "clicking the side button must store Side(1)"
        );
    });
    let paths = rendered_paths(&mut cx);
    assert!(
        paths_contain(&paths, "conflict-region-preview"),
        "preview shows once the (only) region is chosen: {paths:?}"
    );

    // Click both, then base, then side 1 (index 0): each re-targets the slot.
    assert!(click_region_both(&mut cx, 0), "both button must be clickable");
    view.read_with(cx, |view: &AppView, _| {
        assert_eq!(view.conflict_view.region_choices, vec![Some(RegionChoice::Both)]);
    });
    assert!(click_region_base(&mut cx, 0), "base button must be clickable");
    view.read_with(cx, |view: &AppView, _| {
        assert_eq!(view.conflict_view.region_choices, vec![Some(RegionChoice::Base)]);
    });
    assert!(
        click_region_side(&mut cx, 0, 0),
        "side button (region 0, side 0) must be clickable"
    );
    view.read_with(cx, |view: &AppView, _| {
        assert_eq!(view.conflict_view.region_choices, vec![Some(RegionChoice::Side(0))]);
    });

    // Click apply: synchronously writes the Side(0) merge and stages it.
    let paths = rendered_paths(&mut cx);
    assert!(paths_contain(&paths, "conflict-apply-regions"));
    cx.update(|window, cx| window.click("conflict-apply-regions", cx));
    assert_eq!(
        fixture.read("f.txt"),
        SINGLE_OURS.as_bytes(),
        "clicking apply-regions writes the chosen per-region merge"
    );
    assert_eq!(git_unmerged(fixture.path(), "f.txt"), "");

    settle(&mut cx);
    view.read_with(cx, |view: &AppView, _| {
        assert!(view.conflict_view.open);
        assert_eq!(view.conflict_view.selected, None);
        assert!(view.conflict_view.region_choices.is_empty());
        assert_eq!(view.conflict_view.error, None);
        let notice = view.conflict_view.notice.as_deref().expect("resolved notice");
        assert!(notice.contains("resolved") && notice.contains("f.txt"), "notice: {notice:?}");
    });
}

#[gpui::test]
fn ui_no_region_section_for_regionless_doc(cx: &mut gpui::TestAppContext) {
    if !git_available() {
        println!("skip: git");
        return;
    }
    init(cx);
    let fixture = make_git_modify_delete_fixture("ui-regionless");
    let (view, mut cx) = conflict_window(cx, fixture.root.clone());
    draw(&mut cx);
    select_f_git(&mut cx, &view);

    view.read_with(cx, |view: &AppView, _| {
        let doc = view.conflict_view.document.as_ref().expect("document loaded");
        assert!(
            doc.regions.is_empty(),
            "modify/delete doc has no parsed regions: {:?}",
            doc.regions
        );
        assert!(
            !conflicts::region_choices_needed(doc),
            "regionless doc must not need region choices"
        );
        assert!(
            view.conflict_view.region_choices.is_empty(),
            "regionless doc initializes no choice slots: {:?}",
            view.conflict_view.region_choices
        );
    });

    let paths = rendered_paths(&mut cx);
    for needle in [
        "conflict-region-side",
        "conflict-region-both",
        "conflict-region-base",
        "conflict-apply-regions",
        "conflict-region-preview",
    ] {
        assert!(
            !paths_contain(&paths, needle),
            "regionless doc must render no {needle:?}: {paths:?}"
        );
    }
    // Existing take-side UI remains.
    assert!(has_take_side(&paths, 0), "take side 0 remains: {paths:?}");
    assert!(has_take_side(&paths, 1), "take side 1 remains: {paths:?}");
    assert!(
        paths_contain(&paths, "conflict-mark-resolved"),
        "mark resolved remains: {paths:?}"
    );
}

#[gpui::test]
fn ui_no_region_section_for_binary_doc(cx: &mut gpui::TestAppContext) {
    if !git_available() {
        println!("skip: git");
        return;
    }
    init(cx);
    let fixture = make_git_binary_fixture("ui-binary");
    let (view, mut cx) = conflict_window(cx, fixture.root.clone());
    draw(&mut cx);
    select_f_git(&mut cx, &view);

    view.read_with(cx, |view: &AppView, _| {
        let doc = view.conflict_view.document.as_ref().expect("binary document loaded");
        assert_eq!(doc.kind, ConflictContentKind::Binary, "doc: {doc:?}");
        assert!(doc.regions.is_empty(), "binary doc has no regions");
        assert!(!conflicts::region_choices_needed(doc));
        assert!(view.conflict_view.region_choices.is_empty());
    });

    let paths = rendered_paths(&mut cx);
    for needle in [
        "conflict-region-side",
        "conflict-region-both",
        "conflict-region-base",
        "conflict-apply-regions",
        "conflict-region-preview",
    ] {
        assert!(
            !paths_contain(&paths, needle),
            "binary doc must render no {needle:?}: {paths:?}"
        );
    }
    assert!(has_take_side(&paths, 0), "take side remains for binary: {paths:?}");
}

// ---------------------------------------------------------------------------
// 11. Reconcile resets choices; close/toggle clears them.

// ---------------------------------------------------------------------------

#[gpui::test]
fn reconcile_resets_choices_and_close_toggle_clear_choices(
    cx: &mut gpui::TestAppContext,
) {
    if !git_available() {
        println!("skip: git");
        return;
    }
    init(cx);
    let fixture = make_git_fixture(
        "reconcile-regions",
        &[("f.txt", SINGLE_BASE, SINGLE_OURS, SINGLE_THEIRS)],
        false,
    );
    let (view, mut cx) = conflict_window(cx, fixture.root.clone());
    draw(&mut cx);
    select_f_git(&mut cx, &view);
    let original_raw = fixture.read_text("f.txt");
    let model = view
        .read_with(cx, |view: &AppView, _| view.model.clone().expect("fixture model"));

    // External change (still one region): reconcile reloads the document
    // and resets stale choices to all-None for the new region count.
    view.update(cx, |view, cx| {
        view.set_conflict_region_choice(0, Some(RegionChoice::Both), cx);
    });
    let tampered = original_raw.replace("ours line", "reconciled line");
    fixture.write("f.txt", &tampered);
    let model_again = model.clone();
    view.update(cx, |view, _cx| view.reconcile_conflicts_after_load(&model_again));
    view.read_with(cx, |view: &AppView, _| {
        assert_eq!(view.conflict_view.selected.as_deref(), Some("f.txt"));
        let doc = view.conflict_view.document.as_ref().expect("reconciled document");
        assert_eq!(doc.raw.as_deref(), Some(tampered.as_str()));
        assert_eq!(doc.regions.len(), 1);
        assert_eq!(
            view.conflict_view.region_choices,
            vec![None],
            "reconcile after an external change must reset choices to all-None"
        );
    });

    // External change removing the markers (still unmerged, still listed):
    // choices truncate to the new (zero) region count.
    fixture.write("f.txt", "no markers here\n");
    let model_again = model.clone();
    view.update(cx, |view, _cx| view.reconcile_conflicts_after_load(&model_again));
    view.read_with(cx, |view: &AppView, _| {
        let doc = view.conflict_view.document.as_ref().expect("reconciled document");
        assert_eq!(doc.raw.as_deref(), Some("no markers here\n"));
        assert!(doc.regions.is_empty());
        assert!(
            view.conflict_view.region_choices.is_empty(),
            "choices truncate to the new region count: {:?}",
            view.conflict_view.region_choices
        );
    });

    // Restore the conflicted text: reconcile brings the region (and one
    // fresh None slot) back.
    fixture.write("f.txt", &original_raw);
    let model_again = model.clone();
    view.update(cx, |view, _cx| view.reconcile_conflicts_after_load(&model_again));
    view.read_with(cx, |view: &AppView, _| {
        assert_eq!(view.conflict_view.region_choices, vec![None]);
    });

    // Closing the workspace clears choices but keeps conflict mode open.
    view.update(cx, |view, cx| {
        view.set_conflict_region_choice(0, Some(RegionChoice::Side(0)), cx);
        view.close_conflict_workspace(cx);
    });
    view.read_with(cx, |view: &AppView, _| {
        assert!(view.conflict_view.open, "close workspace keeps conflict mode open");
        assert_eq!(view.conflict_view.selected, None);
        assert_eq!(view.conflict_view.document, None);
        assert!(
            view.conflict_view.region_choices.is_empty(),
            "close workspace clears region choices"
        );
    });

    // Toggling conflict mode shut clears choices too.
    view.update(cx, |view, cx| {
        view.select_conflict("f.txt", cx);
        view.set_conflict_region_choice(0, Some(RegionChoice::Both), cx);
        view.toggle_conflicts(cx);
    });
    view.read_with(cx, |view: &AppView, _| {
        assert!(!view.conflict_view.open, "toggle closes conflict mode");
        assert!(
            view.conflict_view.region_choices.is_empty(),
            "closing conflict mode clears region choices"
        );
    });
}

// ---------------------------------------------------------------------------
// Source pins.

// ---------------------------------------------------------------------------

fn source_of(name: &str) -> String {
    fs::read_to_string(format!("{}/src/{name}", env!("CARGO_MANIFEST_DIR")))
        .unwrap_or_else(|error| panic!("read src/{name}: {error}"))
}

/// Body of the first `fn <signature>` in `source`, up to the next sibling
/// function at the same indent (or EOF).
fn fn_body(source: &str, signature: &str) -> String {
    let marker = format!("fn {signature}");
    let start = source
        .find(&marker)
        .unwrap_or_else(|| panic!("missing {marker:?}"));
    let rest = &source[start..];
    let mut end = rest.len();
    for next in [
        "\n    pub(crate) fn ",
        "\n    fn ",
        "\n    pub fn ",
        "\npub(crate) fn ",
        "\npub fn ",
        "\nfn ",
    ] {
        if let Some(pos) = rest[marker.len()..].find(next) {
            end = end.min(marker.len() + pos);
        }
    }
    rest[..end].to_string()
}

/// Bodies of the given view.rs methods plus (one level) the bodies of any
/// view.rs helper they call, so a shared-helper implementation still pins.
fn method_bodies(view_src: &str, signatures: &[&str]) -> String {
    let mut bodies = String::new();
    for sig in signatures {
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
            && !signatures.iter().any(|sig| token.starts_with(sig.trim_end_matches('(')))
        {
            if let Ok(body) = std::panic::catch_unwind(|| fn_body(view_src, &format!("{token}("))) {
                bodies.push_str(&body);
                bodies.push('\n');
            }
        }
    }
    bodies
}

#[test]
fn region_resolution_source_pins_contract() {
    let conflicts_src = source_of("conflicts.rs");
    let conflict_src = source_of("conflict_view.rs");
    let view_src = source_of("view.rs");

    // --- conflicts.rs: the public per-region API. ---
    let enum_at = conflicts_src
        .find("pub enum RegionChoice")
        .expect("conflicts.rs must define pub enum RegionChoice");
    let enum_body = &conflicts_src[enum_at..enum_at + 400];
    for needle in ["Side(usize)", "Both", "Base"] {
        assert!(
            enum_body.contains(needle),
            "RegionChoice must carry {needle:?}: {enum_body:?}"
        );
    }
    assert!(
        conflicts_src.contains("pub fn region_choices_needed"),
        "conflicts.rs must expose region_choices_needed"
    );
    assert!(
        conflicts_src.contains("pub fn resolve_regions"),
        "conflicts.rs must expose resolve_regions"
    );
    let resolve_body = fn_body(&conflicts_src, "resolve_regions(");
    let resolve_lower = resolve_body.to_lowercase();
    assert!(
        resolve_body.contains("Text"),
        "resolve_regions must gate on the Text content kind: {resolve_body:.200}"
    );
    assert!(
        resolve_lower.contains("incomplete") || resolve_lower.contains("region count"),
        "resolve_regions refusal must mention incomplete choices / region count"
    );

    // --- conflict_view.rs: draft state + region workspace UI. ---
    for needle in [
        "pub region_choices",
        "region_choices_needed",
        "resolve_regions",
        "apply regions",
        "conflict-apply-regions",
        "conflict-region-side",
        "conflict-region-both",
        "conflict-region-base",
        "conflict-region-preview",
        "apply_conflict_regions",
        "choose a side for every region",
    ] {
        let found = conflict_src.contains(needle)
            || conflict_src.to_lowercase().contains(&needle.to_lowercase());
        assert!(found, "conflict_view.rs must contain {needle:?}");
    }
    let workspace = fn_body(&conflict_src, "render_conflict_workspace(");
    assert!(
        workspace.contains("region_choices_needed"),
        "workspace must gate the region section on region_choices_needed"
    );
    assert!(
        workspace.contains("resolve_regions"),
        "workspace preview must be computed with resolve_regions"
    );
    assert!(
        workspace.contains("disabled"),
        "apply-regions button must be disabled until complete/not busy"
    );
    assert!(
        workspace.contains("action_task") && workspace.contains("agent_is_running"),
        "workspace must check the busy guards for the apply button"
    );
    // Per-region side buttons are rendered for each region's sides.
    let region_at = workspace
        .find("conflict-region-side")
        .expect("workspace must render conflict-region-side buttons");
    let after_region = &workspace[region_at..];
    assert!(
        after_region.contains("conflict-region-both") || workspace.contains("conflict-region-both"),
        "workspace must render a both button per region"
    );

    // --- view.rs: choice setter, guarded apply, lifecycle resets. ---
    let bodies = method_bodies(
        &view_src,
        &["set_conflict_region_choice(", "apply_conflict_regions("],
    );
    for needle in [
        "region_choices",
        "resolve_regions",
        "conflicts::load",
        "resolve_with_bytes",
        "apply_conflict_resolution",
        "action_task",
        "agent_is_running",
        "cx.notify()",
    ] {
        assert!(
            bodies.contains(needle),
            "set/apply region-choice methods (or their helper) must use {needle:?}"
        );
    }
    let bodies_lower = bodies.to_lowercase();
    assert!(
        bodies_lower.contains("changed") || bodies_lower.contains("reload"),
        "apply must guard on the file having changed since load (changed/reload wording)"
    );

    let select_body = fn_body(&view_src, "select_conflict(");
    assert!(
        select_body.contains("region_choices"),
        "select_conflict must initialize region_choices from the loaded document"
    );
    let reconcile_body = fn_body(&view_src, "reconcile_conflicts_after_load(");
    assert!(
        reconcile_body.contains("region_choices"),
        "reconcile_conflicts_after_load must reset/truncate region_choices on reload"
    );
    let close_body = fn_body(&view_src, "close_conflict_workspace(");
    assert!(
        close_body.contains("region_choices"),
        "close_conflict_workspace must clear region_choices"
    );
}

// ---------------------------------------------------------------------------
// Judge probes (Stage 5 review): guard coverage not exercised above.
// ---------------------------------------------------------------------------

#[gpui::test]
fn judge_changed_outside_block_and_stale_external_resolution_are_guarded(
    cx: &mut gpui::TestAppContext,
) {
    if !git_available() {
        println!("skip: git");
        return;
    }
    init(cx);
    let fixture = make_git_fixture(
        "judge-changed-outside",
        &[("f.txt", SINGLE_BASE, SINGLE_OURS, SINGLE_THEIRS)],
        false,
    );
    let (view, mut cx) = conflict_window(cx, fixture.root.clone());
    draw(&mut cx);
    select_f_git(&mut cx, &view);

    // Merge-style region has no base: no base button may be rendered.
    let paths = rendered_paths(&mut cx);
    assert!(
        paths_contain(&paths, "conflict-region-side")
            && paths_contain(&paths, "conflict-region-both"),
        "side/both controls render for a 2-sided merge region: {paths:?}"
    );
    assert!(
        !paths_contain(&paths, "conflict-region-base"),
        "base button must be absent when the region has no base: {paths:?}"
    );

    view.update(cx, |view, cx| {
        view.set_conflict_region_choice(0, Some(RegionChoice::Both), cx);
    });

    // External edit OUTSIDE the conflict block (common text only): the
    // apply-time fresh load must still refuse to overwrite.
    let tampered = fixture
        .read_text("f.txt")
        .replace("pre\n", "PRE\n");
    assert!(tampered.starts_with("PRE\n"), "tamper outside block: {tampered:?}");
    fixture.write("f.txt", &tampered);
    view.update(cx, |view, cx| view.apply_conflict_regions(cx));
    assert_eq!(
        fixture.read("f.txt"),
        tampered.as_bytes(),
        "outside-block external edit must not be overwritten"
    );
    view.read_with(cx, |view: &AppView, _| {
        assert_eq!(view.conflict_view.selected.as_deref(), Some("f.txt"));
        let error = view.conflict_view.error.as_deref().expect("changed guard error");
        assert!(
            error.to_lowercase().contains("changed"),
            "outside-block guard error must mention changed: {error:?}"
        );
        let doc = view.conflict_view.document.as_ref().expect("refreshed doc");
        assert_eq!(doc.raw.as_deref(), Some(tampered.as_str()));
        assert_eq!(view.conflict_view.region_choices, vec![None]);
    });

    // Stale external resolution: the file is externally rewritten to a
    // clean resolved text (still unmerged in the index, region count
    // drops to zero). Apply must not clobber it with the staged merge.
    view.update(cx, |view, cx| {
        view.set_conflict_region_choice(0, Some(RegionChoice::Both), cx);
    });
    fixture.write("f.txt", SINGLE_OURS);
    view.update(cx, |view, cx| view.apply_conflict_regions(cx));
    assert_eq!(
        fixture.read("f.txt"),
        SINGLE_OURS.as_bytes(),
        "stale external resolution must not be overwritten by a later apply"
    );
    view.read_with(cx, |view: &AppView, _| {
        assert_eq!(view.conflict_view.selected.as_deref(), Some("f.txt"));
        let error = view.conflict_view.error.as_deref().expect("changed guard error");
        assert!(
            error.to_lowercase().contains("changed"),
            "stale-resolution guard error must mention changed: {error:?}"
        );
        let doc = view.conflict_view.document.as_ref().expect("refreshed doc");
        assert_eq!(doc.raw.as_deref(), Some(SINGLE_OURS));
        assert!(doc.regions.is_empty(), "resolved text has no regions: {:?}", doc.regions);
        assert!(
            view.conflict_view.region_choices.is_empty(),
            "choices reset to the new (zero) region count: {:?}",
            view.conflict_view.region_choices
        );
    });
}

#[gpui::test]
fn judge_jj_three_sided_ui_side_two_and_rapid_reapply(cx: &mut gpui::TestAppContext) {
    use gpui::test::TestWindowExt as _;
    if !jj_available() {
        println!("skip: jj");
        return;
    }
    init(cx);
    let fixture = make_jj_custom_fixture(
        "judge-jj-three-ui",
        &[(
            "f.txt",
            "pre\nbase\npost\n",
            &["pre\nA-only\npost\n", "pre\nB-only\npost\n", "pre\nC-only\npost\n"],
        )],
    );
    let (view, mut cx) = conflict_window(cx, fixture.root.clone());
    draw(&mut cx);
    select_f_git(&mut cx, &view);

    view.read_with(cx, |view: &AppView, _| {
        let doc = view.conflict_view.document.as_ref().expect("jj document loaded");
        assert_eq!(doc.regions.len(), 1);
        assert_eq!(doc.regions[0].sides.len(), 3);
        assert_eq!(view.conflict_view.region_choices, vec![None]);
    });

    // The third side (index 2) must have a rendered, clickable control.
    assert!(
        click_region_side(&mut cx, 0, 2),
        "3-sided region must render a side-2 region control"
    );
    view.read_with(cx, |view: &AppView, _| {
        assert_eq!(
            view.conflict_view.region_choices,
            vec![Some(RegionChoice::Side(2))]
        );
    });
    let paths = rendered_paths(&mut cx);
    assert!(
        paths_contain(&paths, "conflict-region-preview"),
        "preview shows after choosing the third side: {paths:?}"
    );

    cx.update(|window, cx| window.click("conflict-apply-regions", cx));
    assert_eq!(
        fixture.read("f.txt"),
        b"pre\nC-only\npost\n",
        "applying via the third-side control writes side 2 exactly"
    );

    // Rapid second apply before the reload settles: must not rewrite.
    view.update(cx, |view, cx| view.apply_conflict_regions(cx));
    assert_eq!(
        fixture.read("f.txt"),
        b"pre\nC-only\npost\n",
        "rapid re-apply after resolution must not rewrite the file"
    );

    settle(&mut cx);
    view.read_with(cx, |view: &AppView, _| {
        assert!(view.conflict_view.open);
        assert_eq!(view.conflict_view.selected, None);
        assert!(view.conflict_view.region_choices.is_empty());
        assert_eq!(view.conflict_view.error, None);
        let notice = view.conflict_view.notice.as_deref().expect("resolved notice");
        assert!(notice.contains("resolved") && notice.contains("f.txt"), "notice: {notice:?}");
    });
    assert!(!jj_still_lists(fixture.path(), "f.txt"));
}
