//! Stage 1B red tests: graph canvas rendering performance.
//!
//! These tests encode the Stage 1B performance contract:
//! 1. wheel pan/zoom on a 300-node graph must not rebuild the whole graph view
//!    (it becomes a Live camera transform, so the 100-step workload drops from
//!    ~850 ms to startup time);
//! 2. selection/search on a 300-node graph stays bounded (memoized cards / no
//!    expensive full rebuild);
//! 3. card typography is fixed world geometry scaled by the camera transform,
//!    not re-shaped at every zoom step.
//!
//! All timings are printed with `--nocapture`. Tests are red on the current
//! code (pre-Stage 1B) and are expected to pass once pan/zoom is live-only and
//! cards are memoized with fixed world typography.

mod common;
mod stage1b_support;

use std::path::Path;
use std::time::Duration;

use common::{write_script, SyntheticStore, TempDir, TreeSnapshot};
use serde_json::{json, Value};

use stage1b_support::gui_tree_timed;

const VIEWPORT: &str = "1440x900";
const TIMEOUT: Duration = Duration::from_secs(60);
const WHEEL_300_THRESHOLD_MS: f64 = 400.0;
const SELECTION_SEARCH_300_THRESHOLD_MS: f64 = 230.0;

fn wheel_script() -> String {
    let mut events = Vec::new();
    for i in 0..100usize {
        let t = 0.01 * (i as f64 + 1.0);
        let event = match i % 4 {
            0 => json!({"t": t, "type": "wheel", "key": "graph-canvas", "dy": -120}),
            1 => json!({"t": t, "type": "wheel", "key": "graph-canvas", "dy": 120}),
            2 => json!({"t": t, "type": "wheel", "key": "graph-canvas", "dy": -120, "shift": true}),
            _ => json!({"t": t, "type": "wheel", "key": "graph-canvas", "dy": 120, "shift": true}),
        };
        events.push(event);
    }
    Value::Array(events).to_string()
}

fn selection_search_script(card_key: &str, close_overlay: bool) -> String {
    let mut events = Vec::new();
    if close_overlay {
        events.push(json!({"t": 0.02, "type": "key", "name": "h"}));
    }
    events.push(json!({"t": 0.10, "type": "tap", "key": card_key}));
    events.push(json!({"t": 0.20, "type": "key", "name": "/"}));
    events.push(json!({"t": 0.30, "type": "type", "text": "storage", "every": 0.01}));
    Value::Array(events).to_string()
}

fn measure_nodes(node_count: usize) -> (f64, f64) {
    let store = SyntheticStore::new(node_count);
    let scratch = TempDir::new(&format!("stage1b-wheel-{node_count}"));
    let base_path = scratch.file(&format!("base-{node_count}.tree.json"));
    let (base_tree, startup) = gui_tree_timed(
        &base_path,
        store.root(),
        VIEWPORT,
        &[],
        TIMEOUT,
    );
    let base_snapshot = TreeSnapshot::parse(&base_tree);
    assert!(
        base_snapshot.element_by_key("graph-canvas").is_some(),
        "synthetic {node_count}-node store must render the graph canvas"
    );
    assert!(
        base_snapshot
            .elements
            .iter()
            .any(|element| element.key.as_deref().is_some_and(|key| key.starts_with("card-"))),
        "synthetic {node_count}-node store must render cards"
    );

    let script_path = write_script(
        &scratch,
        &format!("wheel-{node_count}.script.json"),
        &wheel_script(),
    );
    let tree_path = scratch.file(&format!("wheel-{node_count}.tree.json"));
    let (tree, wheel_elapsed) = gui_tree_timed(
        &tree_path,
        store.root(),
        VIEWPORT,
        &["--script", script_path.to_str().expect("utf-8 script path")],
        TIMEOUT,
    );
    let snapshot = TreeSnapshot::parse(&tree);
    assert!(
        snapshot.element_by_key("graph-canvas").is_some(),
        "wheel script tree must still have the graph canvas"
    );
    assert!(
        snapshot
            .elements
            .iter()
            .any(|element| element.key.as_deref().is_some_and(|key| key.starts_with("card-"))),
        "wheel script must leave cards visible"
    );

    (
        startup.as_secs_f64() * 1000.0,
        wheel_elapsed.as_secs_f64() * 1000.0,
    )
}

#[test]
fn wheel_pan_zoom_on_300_nodes_does_not_rebuild_the_graph_view() {
    let (startup_ms, wheel_ms) = measure_nodes(300);
    println!(
        "STAGE1B_PERF nodes=300 startup_ms={startup_ms:.2} wheel100_ms={wheel_ms:.2} threshold_ms={WHEEL_300_THRESHOLD_MS:.0}"
    );

    // 100 nodes is a lower-scale guard (printed, not a red assertion: the
    // current ~200 ms is too close to a safe threshold to fail reliably).
    let (startup_100_ms, wheel_100_ms) = measure_nodes(100);
    println!(
        "STAGE1B_PERF nodes=100 startup_ms={startup_100_ms:.2} wheel100_ms={wheel_100_ms:.2} (guard)"
    );
    assert!(
        wheel_100_ms < 600.0,
        "100-node wheel script should not hang (got {wheel_100_ms:.2} ms)"
    );

    assert!(
        wheel_ms < WHEEL_300_THRESHOLD_MS,
        "100 wheel pan/zoom events on 300 nodes took {wheel_ms:.2} ms \
         (startup {startup_ms:.2} ms); threshold is {WHEEL_300_THRESHOLD_MS:.0} ms. \
         Pan/zoom must be a Live camera transform only: no view rebuild, layout \
         rebuild or text reshaping per wheel event."
    );
}

#[test]
fn selection_and_search_on_300_nodes_stays_bounded() {
    let store = SyntheticStore::new(300);
    let scratch = TempDir::new("stage1b-selection-300");
    let base_path = scratch.file("base.tree.json");
    let (base_tree, startup) = gui_tree_timed(&base_path, store.root(), VIEWPORT, &[], TIMEOUT);
    let base_snapshot = TreeSnapshot::parse(&base_tree);
    let card_key = base_snapshot
        .elements
        .iter()
        .filter_map(|element| element.key.as_deref())
        .find(|key| key.starts_with("card-"))
        .expect("synthetic store must render cards")
        .to_string();

    let script_path = write_script(
        &scratch,
        "selection-search.script.json",
        &selection_search_script(
            &card_key,
            base_snapshot.element_by_key("history-overlay").is_some(),
        ),
    );
    let tree_path = scratch.file("selection-search.tree.json");
    let (tree, elapsed) = gui_tree_timed(
        &tree_path,
        store.root(),
        VIEWPORT,
        &["--script", script_path.to_str().expect("utf-8 script path")],
        TIMEOUT,
    );
    let snapshot = TreeSnapshot::parse(&tree);
    assert!(
        snapshot.element_by_key("search").is_some(),
        "selection/search tree must keep the search field"
    );
    assert_eq!(
        snapshot.element_by_key("search").and_then(|element| element.text.as_deref()),
        Some("storage"),
        "the scripted query should reach the search field"
    );
    assert!(
        snapshot
            .elements
            .iter()
            .any(|element| element.text.as_deref() == Some(card_key.trim_start_matches("card-"))),
        "tapping {card_key} should select it and expose its id in the inspector"
    );

    let selection_ms = elapsed.as_secs_f64() * 1000.0;
    println!(
        "STAGE1B_PERF nodes=300 startup_ms={:.2} selection_search_ms={selection_ms:.2} threshold_ms={SELECTION_SEARCH_300_THRESHOLD_MS:.0}",
        startup.as_secs_f64() * 1000.0
    );
    assert!(
        selection_ms < SELECTION_SEARCH_300_THRESHOLD_MS,
        "selection/search script on 300 nodes took {selection_ms:.2} ms \
         (startup {:.2} ms); threshold is {SELECTION_SEARCH_300_THRESHOLD_MS:.0} ms. \
         Large-graph selection and search must stay responsive (memoized cards, \
         no expensive full graph rebuild per event).",
        startup.as_secs_f64() * 1000.0
    );
}

fn direct_text_style(tree: &Value, card_key: &str) -> (f64, f64) {
    let elements = tree["elements"].as_array().expect("elements array");
    let card = elements
        .iter()
        .find(|element| element["key"].as_str() == Some(card_key))
        .expect("card key exists in tree");
    let card_path = card["path"].as_str().expect("card path");
    let title = elements
        .iter()
        .find(|element| {
            element["role"].as_str() == Some("text")
                && element["path"]
                    .as_str()
                    .and_then(|path| path.rsplit_once('/').map(|(parent, _)| parent == card_path))
                    .unwrap_or(false)
        })
        .expect("card has a direct title text child");
    let style = title
        .get("textStyle")
        .expect("title text carries a textStyle");
    let size = style["size"].as_f64().expect("textStyle size");
    let line_height = style["lineHeight"].as_f64().expect("textStyle lineHeight");
    (size, line_height)
}

#[test]
fn card_typography_stays_world_fixed_when_zooming() {
    let store = Path::new("/deccy-new");
    let scratch = TempDir::new("stage1b-typography");
    let base_path = scratch.file("base.tree.json");
    let (base_tree, _) = gui_tree_timed(&base_path, store, VIEWPORT, &[], TIMEOUT);
    let base_value: Value = serde_json::from_str(&base_tree).expect("base tree JSON");
    let base_elements = base_value["elements"].as_array().expect("base elements");
    let card_key = base_elements
        .iter()
        .find_map(|element| {
            let key = element["key"].as_str()?;
            key.starts_with("card-").then(|| key.to_string())
        })
        .expect("fixture renders cards");
    let base_card = base_elements
        .iter()
        .find(|element| element["key"].as_str() == Some(card_key.as_str()))
        .expect("base card");
    let base_rect = base_card["rect"].as_array().expect("base card rect");
    let base_width = base_rect[2].as_f64().expect("base card width");
    let (base_size, base_line_height) = direct_text_style(&base_value, &card_key);

    let mut zoom_events = Vec::new();
    if base_tree.contains("\"key\": \"history-overlay\"") {
        zoom_events.push(json!({"t": 0.02, "type": "key", "name": "h"}));
    }
    zoom_events.push(json!({"t": 0.1, "type": "wheel", "key": "graph-canvas", "dy": -120}));
    let script_path = write_script(
        &scratch,
        "zoom.script.json",
        &Value::Array(zoom_events).to_string(),
    );
    let zoom_path = scratch.file("zoom.tree.json");
    let (zoom_tree, _) = gui_tree_timed(
        &zoom_path,
        store,
        VIEWPORT,
        &["--script", script_path.to_str().expect("utf-8 script path")],
        TIMEOUT,
    );
    let zoom_value: Value = serde_json::from_str(&zoom_tree).expect("zoom tree JSON");
    let zoom_card = zoom_value["elements"]
        .as_array()
        .expect("zoom elements")
        .iter()
        .find(|element| element["key"].as_str() == Some(card_key.as_str()))
        .expect("zoomed card");
    let zoom_rect = zoom_card["rect"].as_array().expect("zoom card rect");
    let zoom_width = zoom_rect[2].as_f64().expect("zoom card width");
    let (zoom_size, zoom_line_height) = direct_text_style(&zoom_value, &card_key);

    let card_ratio = zoom_width / base_width.max(f64::EPSILON);
    let size_ratio = zoom_size / base_size.max(f64::EPSILON);
    let line_height_ratio = zoom_line_height / base_line_height.max(f64::EPSILON);
    println!(
        "STAGE1B_TYPOGRAPHY card={card_key} width_ratio={card_ratio:.3} size_ratio={size_ratio:.3} line_height_ratio={line_height_ratio:.3}"
    );

    assert!(
        card_ratio > 1.2,
        "wheel zoom should scale the card's screen rect (ratio {card_ratio:.3})"
    );
    assert!(
        (size_ratio - 1.0).abs() < 0.02,
        "card title font size changed by {size_ratio:.3}x across wheel zoom \
         ({base_size} -> {zoom_size}); Stage 1B requires fixed world typography \
         scaled by the camera transform, not per-zoom text reshaping"
    );
    assert!(
        (line_height_ratio - 1.0).abs() < 0.02,
        "card title line height changed by {line_height_ratio:.3}x across wheel zoom \
         ({base_line_height} -> {zoom_line_height}); typography must be fixed in \
         world coordinates and scaled by the layer transform"
    );
}
