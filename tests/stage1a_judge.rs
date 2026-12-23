//! Judge integration checks for Stage 1A async startup.
//!
//! Stage 2 replaces the old persistent history panel rows with the history
//! overlay shell (the real VCS graph rows arrive in Stage 4B), so this check
//! only verifies the git-backed scene reaches its overlay shell through
//! `background::poll` without blocking or panicking.

mod common;

use common::{gui_tree, write_script, GitFixture, TempDir, TreeSnapshot};
use serde_json::json;

#[test]
fn async_history_listing_lands_through_poll_in_headless_scene() {
    let fixture = GitFixture::new();
    let scratch = TempDir::new("stage1a-judge-history");
    let script = json!([
        {"t": 0.2, "type": "mark", "name": "settled"}
    ])
    .to_string();
    let script_path = write_script(&scratch, "wait-history.json", &script);

    let tree = gui_tree(
        &scratch,
        "history.json",
        fixture.root(),
        "1440x900",
        &[
            "--scene",
            "history",
            "--script",
            script_path.to_str().expect("utf-8 script path"),
        ],
    );
    let snapshot = TreeSnapshot::parse(&tree);
    assert!(
        snapshot.element_by_key("history-overlay").is_some(),
        "the git-backed history scene must mount the Stage 2 history overlay shell"
    );
}
