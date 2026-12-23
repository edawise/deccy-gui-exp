//! Judge integration checks for Stage 1A async startup: the initial history
//! listing must not block the first frame, but it must still land through
//! `background::poll` so the history panel can render its rows.

mod common;

use common::{gui_tree, write_script, GitFixture, TempDir, TreeSnapshot};
use serde_json::json;

#[test]
fn async_history_listing_lands_through_poll_in_headless_scene() {
    let fixture = GitFixture::new();
    let scratch = TempDir::new("stage1a-judge-history");
    let row_key = format!("history-row:{}", fixture.main_commit);
    let script = json!([
        {"t": 0.1, "type": "tap", "key": row_key, "wait_s": 5.0}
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
        snapshot.element_by_key(&row_key).is_some(),
        "async history listing did not render the main commit row ({row_key})"
    );
    assert!(
        snapshot.element_by_key("history-panel").is_some(),
        "history panel missing after the listing landed"
    );
}
