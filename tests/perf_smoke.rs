//! Stage 0 performance smoke baseline.
//!
//! Builds the synthetic 100- and 300-node stores and prints wall-clock
//! timings for:
//! - headless `--tree` startup/first-frame time,
//! - `--snap` PNG rendering,
//! - a `--script` with ~100 wheel pan/zoom events,
//! - a selection/search script,
//! - a layout-rebuild script (filter menu group-by-type toggle).
//!
//! Timings are printed (run with `--nocapture` to see them inline) and are not
//! hard-asserted; only structural sanity is asserted.

mod common;

use std::fs;
use std::time::Instant;

use common::{gui_tree, run_gui, write_script, SyntheticStore, TempDir, TreeSnapshot};
use serde_json::json;

struct Metrics {
    nodes: usize,
    startup_tree_ms: f64,
    snap_ms: f64,
    wheel_100_ms: f64,
    selection_search_ms: f64,
    layout_toggle_ms: f64,
    elements: usize,
}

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
    serde_json::Value::Array(events).to_string()
}

fn selection_search_script(card_key: &str, close_overlay: bool) -> String {
    let mut events = Vec::new();
    if close_overlay {
        events.push(json!({"t": 0.02, "type": "key", "name": "h"}));
    }
    events.push(json!({"t": 0.10, "type": "tap", "key": card_key}));
    events.push(json!({"t": 0.20, "type": "key", "name": "/"}));
    events.push(json!({"t": 0.30, "type": "type", "text": "storage", "every": 0.01}));
    serde_json::Value::Array(events).to_string()
}

fn measure(node_count: usize) -> Metrics {
    let store = SyntheticStore::new(node_count);
    let scratch = TempDir::new(&format!("perf-{node_count}"));

    // 1. Headless --tree startup / first frame.
    let start = Instant::now();
    let base_tree = gui_tree(
        &scratch,
        &format!("base-{node_count}.json"),
        store.root(),
        "1440x900",
        &[],
    );
    let startup_tree_ms = start.elapsed().as_secs_f64() * 1000.0;
    let base_snapshot = TreeSnapshot::parse(&base_tree);
    assert!(
        base_snapshot.element_by_key("graph-canvas").is_some(),
        "synthetic store must render the graph canvas"
    );
    assert!(
        !base_tree.contains(&format!("{node_count} nodes")),
        "Stage 2 removes the status-bar numeric count dump"
    );
    let overlay_open = base_snapshot.element_by_key("history-overlay").is_some();
    let card_key = base_snapshot
        .elements
        .iter()
        .filter_map(|element| element.key.as_deref())
        .find(|key| key.starts_with("card-"))
        .expect("synthetic store must render cards")
        .to_string();
    let base_card_rect = base_snapshot
        .rect_by_key(&card_key)
        .expect("card rect present");
    let elements = base_snapshot.elements.len();

    // 2. PNG snapshot at the standard viewport.
    let png = scratch.file(&format!("snap-{node_count}.png"));
    let start = Instant::now();
    let out = run_gui(&[
        "--snap",
        png.to_str().unwrap(),
        "--size",
        "1440x900",
        store.root().to_str().unwrap(),
    ]);
    let snap_ms = start.elapsed().as_secs_f64() * 1000.0;
    assert!(
        out.status.success(),
        "snapshot failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let png_bytes = fs::read(&png).expect("read snapshot PNG");
    assert!(png_bytes.len() > 100, "snapshot PNG is empty");
    assert_eq!(
        &png_bytes[..8],
        &[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]
    );

    // 3. ~100 wheel pan/zoom events.
    let wheel_path = write_script(
        &scratch,
        &format!("wheel-{node_count}.json"),
        &wheel_script(),
    );
    let start = Instant::now();
    let wheel_tree = gui_tree(
        &scratch,
        &format!("wheel-{node_count}.tree.json"),
        store.root(),
        "1440x900",
        &["--script", wheel_path.to_str().unwrap()],
    );
    let wheel_100_ms = start.elapsed().as_secs_f64() * 1000.0;
    let wheel_snapshot = TreeSnapshot::parse(&wheel_tree);
    assert!(
        wheel_snapshot.element_by_key("graph-canvas").is_some(),
        "wheel script tree must still have the graph canvas"
    );

    // 4. Selection + search script.
    let selection_path = write_script(
        &scratch,
        &format!("selection-{node_count}.json"),
        &selection_search_script(&card_key, overlay_open),
    );
    let start = Instant::now();
    let selection_tree = gui_tree(
        &scratch,
        &format!("selection-{node_count}.tree.json"),
        store.root(),
        "1440x900",
        &["--script", selection_path.to_str().unwrap()],
    );
    let selection_search_ms = start.elapsed().as_secs_f64() * 1000.0;
    let selection_snapshot = TreeSnapshot::parse(&selection_tree);
    assert!(
        selection_snapshot.element_by_key("search").is_some(),
        "selection/search tree must keep the search field"
    );

    // 5. Layout rebuild through the binary: settings modal -> group by type
    // (Stage 2 removes the duplicate from the filters menu).
    let mut probe_events = Vec::new();
    if overlay_open {
        probe_events.push(json!({"t": 0.02, "type": "key", "name": "h"}));
    }
    probe_events.push(json!({"t": 0.10, "type": "tap", "key": "settings-button"}));
    let probe_path = write_script(
        &scratch,
        &format!("layout-probe-{node_count}.json"),
        &serde_json::Value::Array(probe_events.clone()).to_string(),
    );
    let probe_tree = gui_tree(
        &scratch,
        &format!("layout-probe-{node_count}.tree.json"),
        store.root(),
        "1440x900",
        &["--script", probe_path.to_str().unwrap()],
    );
    let probe_snapshot = TreeSnapshot::parse(&probe_tree);
    let group_row = probe_snapshot
        .elements
        .iter()
        .find(|element| element.text.as_deref() == Some("group by type"))
        .map(|element| element.rect)
        .expect("settings modal must offer group by type");
    let (gx, gy) = (
        group_row.x + group_row.w / 2.0,
        group_row.y + group_row.h / 2.0,
    );
    probe_events.push(json!({"t": 0.25, "type": "tap", "x": gx, "y": gy}));
    probe_events.push(json!({"t": 0.40, "type": "key", "name": "Escape"}));
    let layout_path = write_script(
        &scratch,
        &format!("layout-{node_count}.json"),
        &serde_json::Value::Array(probe_events).to_string(),
    );
    let start = Instant::now();
    let layout_tree = gui_tree(
        &scratch,
        &format!("layout-{node_count}.tree.json"),
        store.root(),
        "1440x900",
        &["--script", layout_path.to_str().unwrap()],
    );
    let layout_toggle_ms = start.elapsed().as_secs_f64() * 1000.0;
    let layout_snapshot = TreeSnapshot::parse(&layout_tree);
    let toggled_rect = layout_snapshot
        .rect_by_key(&card_key)
        .expect("toggled layout keeps the card");
    assert!(
        (toggled_rect.x - base_card_rect.x).abs() > 0.01
            || (toggled_rect.y - base_card_rect.y).abs() > 0.01,
        "toggling group by type should rebuild the layout (card {card_key} stayed at {base_card_rect:?})"
    );

    Metrics {
        nodes: node_count,
        startup_tree_ms,
        snap_ms,
        wheel_100_ms,
        selection_search_ms,
        layout_toggle_ms,
        elements,
    }
}

#[test]
fn perf_smoke_baseline_100_and_300_nodes() {
    for node_count in [100usize, 300] {
        let metrics = measure(node_count);
        println!(
            "PERF stage0 nodes={} elements={} startup_tree_ms={:.2} snap_ms={:.2} wheel100_ms={:.2} selection_search_ms={:.2} layout_toggle_ms={:.2}",
            metrics.nodes,
            metrics.elements,
            metrics.startup_tree_ms,
            metrics.snap_ms,
            metrics.wheel_100_ms,
            metrics.selection_search_ms,
            metrics.layout_toggle_ms
        );
    }
}
