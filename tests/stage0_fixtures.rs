//! Stage 0 fixture smoke tests: verify the shared fixtures build valid stores
//! and exercise the real git/deccy metadata they promise.

mod common;

use std::collections::BTreeSet;
use std::path::Path;
use std::process::Command;

use common::{blob_digest_hex, gui_tree, write_script, GitFixture, SyntheticStore, TempDir};
use serde_json::{json, Value};

fn deccy_status_json(root: &Path) -> Value {
    let out = Command::new("deccy")
        .args(["status", "--json"])
        .current_dir(root)
        .output()
        .expect("run deccy status --json");
    assert!(
        out.status.success(),
        "deccy status failed in {}:\nstdout: {}\nstderr: {}",
        root.display(),
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).expect("deccy status --json is JSON")
}

#[test]
fn blake3_and_blob_digest_match_deccy_vectors() {
    assert_eq!(
        common::blake3_hex(b""),
        "af1349b9f5f9a1a6a0404dea36dcc9499bcb25c9adc112b7cc9a93cae41f3262"
    );
    assert_eq!(
        common::blake3_hex(b"abc"),
        "6437b3ac38465133ffb63b75273a8db548c558465d79db03fd359c6cd5bd9d85"
    );
    assert_eq!(
        blob_digest_hex(b""),
        "b6aa9f3c176c3240c3f6eba3f3880e00d157e0d0c4388b7685e06faaccbfa630"
    );
}

#[test]
fn synthetic_store_is_clean_and_loads_in_gui() {
    let store = SyntheticStore::new(100);
    assert_eq!(store.nodes.len(), 100);
    assert_eq!(store.decisions.len(), 60);
    assert_eq!(store.connectors.len(), 40);
    assert_eq!(store.claim_paths.len(), 100);
    for id in &store.nodes {
        assert!(store
            .deccy_dir()
            .join("nodes")
            .join(format!("{id}.json"))
            .is_file());
        assert!(store
            .deccy_dir()
            .join("rationale")
            .join(format!("{id}.md"))
            .is_file());
        let claim = &store.claim_paths[id];
        assert!(store.root().join(claim).is_file(), "claim {claim} missing");
    }

    let status = deccy_status_json(store.root());
    assert_eq!(status["ok"], Value::Bool(true), "{status}");
    assert_eq!(status["nodes"], 100, "{status}");
    assert_eq!(status["decisions"], 60, "{status}");
    assert_eq!(status["connectors"], 40, "{status}");
    for key in [
        "stale",
        "unpinned",
        "dangling",
        "drift",
        "missing_claims",
        "missing_rationales",
        "broken",
        "cycles",
        "collisions",
        "orphans",
    ] {
        assert_eq!(
            status[key], 0,
            "synthetic store {key} should be 0: {status}"
        );
    }

    let scratch = TempDir::new("synthetic-check");
    let tree = gui_tree(&scratch, "tree.json", store.root(), "1440x900", &[]);
    assert!(
        !tree.contains("100 nodes"),
        "Stage 2 removes the status-bar numeric count dump"
    );
    assert!(tree.contains("graph-canvas"), "graph canvas should render");
    assert!(
        tree.contains("\"key\": \"card-"),
        "the synthetic store should render at least one graph card"
    );
}

#[test]
fn synthetic_store_supports_1000_nodes() {
    let store = SyntheticStore::new(1000);
    assert_eq!(store.nodes.len(), 1000);
    assert_eq!(store.decisions.len(), 600);
    assert_eq!(store.connectors.len(), 400);
    let status = deccy_status_json(store.root());
    assert_eq!(status["nodes"], 1000, "{status}");
    assert_eq!(status["stale"], 0, "{status}");
    assert_eq!(status["dangling"], 0, "{status}");
    assert_eq!(status["orphans"], 0, "{status}");
}

#[test]
fn git_fixture_has_branches_commits_and_working_tree_changes() {
    let fixture = GitFixture::new();

    let commits: Vec<String> = fixture
        .git(&["log", "--all", "--format=%H"])
        .lines()
        .map(str::to_string)
        .collect();
    assert_eq!(commits.len(), 6, "six commits expected, got {commits:?}");
    for commit in [
        &fixture.base_commit,
        &fixture.main_commit,
        &fixture.feature_commit,
        &fixture.other_commit,
    ] {
        assert!(
            commits.contains(commit),
            "commit {commit} not in log: {commits:?}"
        );
    }

    let branches: BTreeSet<String> = fixture
        .git(&["branch", "--format=%(refname:short)"])
        .lines()
        .map(str::to_string)
        .collect();
    for branch in ["main", "feature", "other"] {
        assert!(
            branches.contains(branch),
            "missing branch {branch}: {branches:?}"
        );
    }
    assert_eq!(fixture.git(&["rev-parse", "--abbrev-ref", "HEAD"]), "main");

    let status = fixture.git(&["status", "--porcelain"]);
    assert!(!status.is_empty(), "working tree should have changes");
    assert!(
        status.contains("artifacts/claims/"),
        "working tree changes should touch claim files:\n{status}"
    );
    // Added working-tree node exists; main-commit deleted node is gone.
    let k_claim = fixture.claim_path(fixture.id("K")).expect("K claim path");
    assert!(fixture.root().join(k_claim).is_file());
    assert!(
        !fixture
            .deccy_dir()
            .join("nodes")
            .join(format!("{}.json", fixture.id("B")))
            .exists(),
        "main deleted B, so B's record must not be in the working tree"
    );

    let status_json = deccy_status_json(fixture.root());
    assert_eq!(status_json["ok"], Value::Bool(true), "{status_json}");
    assert_eq!(status_json["nodes"], 9, "{status_json}");
    assert_eq!(
        status_json["drift"], 1,
        "F's uncommitted claim edit should drift: {status_json}"
    );
    assert_eq!(status_json["stale"], 0, "{status_json}");
    assert_eq!(status_json["unpinned"], 0, "{status_json}");
    assert_eq!(status_json["broken"], 0, "{status_json}");

    let scratch = TempDir::new("git-fixture-check");
    let base_tree = gui_tree(&scratch, "tree.json", fixture.root(), "1440x900", &[]);
    assert!(
        !base_tree.contains("9 nodes"),
        "Stage 2 removes the status-bar numeric count dump"
    );
    assert!(
        base_tree.contains("\"key\": \"history-overlay"),
        "git fixture should mount the history overlay"
    );
    assert!(
        base_tree.contains("\"key\": \"card-"),
        "git fixture should render graph cards"
    );
    // Search-Enter selects the working-tree-only K node and shows its title
    // in the inspector without relying on any hidden/rail row.
    let script = json!([
        {"t": 0.1, "type": "key", "name": "/"},
        {"t": 0.2, "type": "type", "text": "working focus", "every": 0.01},
        {"t": 0.4, "type": "key", "name": "Enter"},
        {"t": 0.5, "type": "mark", "name": "selected"}
    ])
    .to_string();
    let script_path = write_script(&scratch, "select-k.json", &script);
    let tree = gui_tree(
        &scratch,
        "selected.json",
        fixture.root(),
        "1440x900",
        &["--script", script_path.to_str().expect("utf-8 script path")],
    );
    assert!(
        tree.contains("model: working focus"),
        "gui should load the working-tree model and show K"
    );
}
