//! Stage 2 acceptance: shell restructuring, canonical control homes,
//! duplication and filler removal.
//!
//! These tests drive the real binary headlessly against the `/deccy-new`
//! fixture (a git-backed store with revisions, so the history overlay starts
//! open) and inspect the emitted element tree. They encode the Stage 2 shell
//! contract: no left rail/node panel, a full-width graph canvas and right
//! inspector, a toggleable left history overlay slot shared with Compare and
//! Conflicts, canonical toolbar/menu controls, and no legacy filler/pills.

mod common;

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use common::{gui_tree, write_script, TempDir, TreeSnapshot};
use serde_json::{json, Value};

const STORE: &str = "/deccy-new";
const VIEWPORT: &str = "1440x900";

// ---------------------------------------------------------------------------
// Drivers and tree helpers
// ---------------------------------------------------------------------------

fn tree_at(scratch: &TempDir, name: &str, store: &Path, size: &str, extra: &[&str]) -> String {
    gui_tree(scratch, name, store, size, extra)
}

fn tree_of(scratch: &TempDir, name: &str) -> String {
    tree_at(scratch, name, Path::new(STORE), VIEWPORT, &[])
}

fn scene_tree(scratch: &TempDir, scene: &str) -> String {
    tree_at(
        scratch,
        &format!("scene-{scene}.json"),
        Path::new(STORE),
        VIEWPORT,
        &["--scene", scene],
    )
}

fn script_tree(scratch: &TempDir, name: &str, events: &[Value], extra: &[&str]) -> String {
    let script = Value::Array(events.to_vec()).to_string();
    let path = write_script(scratch, &format!("{name}.script.json"), &script);
    let mut args = vec!["--script", path.to_str().expect("utf-8 script path")];
    args.extend_from_slice(extra);
    tree_at(
        scratch,
        &format!("{name}.tree.json"),
        Path::new(STORE),
        VIEWPORT,
        &args,
    )
}

fn keyed(scratch: &TempDir, name: &str, events: &[Value]) -> String {
    script_tree(scratch, name, events, &[])
}

fn snapshot(tree: &str) -> TreeSnapshot {
    TreeSnapshot::parse(tree)
}

fn elements(tree: &str) -> Vec<Value> {
    let value: Value = serde_json::from_str(tree).expect("the tree is JSON");
    value["elements"]
        .as_array()
        .expect("the tree has an elements array")
        .clone()
}

fn key_of(element: &Value) -> Option<&str> {
    element.get("key").and_then(Value::as_str)
}

fn text_of(element: &Value) -> Option<&str> {
    element.get("text").and_then(Value::as_str)
}

fn path_of(element: &Value) -> Option<&str> {
    element.get("path").and_then(Value::as_str)
}

fn rect_of(element: &Value) -> Option<[f64; 4]> {
    let rect = element.get("rect")?.as_array()?;
    Some([
        rect.first()?.as_f64()?,
        rect.get(1)?.as_f64()?,
        rect.get(2)?.as_f64()?,
        rect.get(3)?.as_f64()?,
    ])
}

fn keys(tree: &str) -> Vec<String> {
    elements(tree)
        .iter()
        .filter_map(|element| key_of(element).map(str::to_string))
        .collect()
}

fn has_key(tree: &str, key: &str) -> bool {
    keys(tree).iter().any(|candidate| candidate == key)
}

fn keys_with_prefix(tree: &str, prefix: &str) -> Vec<String> {
    keys(tree)
        .into_iter()
        .filter(|key| key.starts_with(prefix))
        .collect()
}

fn assert_key(tree: &str, key: &str) {
    assert!(
        has_key(tree, key),
        "expected keyed element {key:?}\ntree (truncated):\n{}",
        truncate(tree, 4000)
    );
}

fn assert_no_key(tree: &str, key: &str) {
    assert!(
        !has_key(tree, key),
        "did not expect keyed element {key:?}\ntree (truncated):\n{}",
        truncate(tree, 4000)
    );
}

fn texts(tree: &str) -> Vec<String> {
    elements(tree)
        .iter()
        .filter(|element| element.get("role").and_then(Value::as_str) == Some("text"))
        .filter_map(|element| text_of(element).map(str::to_string))
        .collect()
}

fn joined_text(tree: &str) -> String {
    texts(tree).join("\n")
}

fn texts_under_key(tree: &str, key: &str) -> Vec<String> {
    let all = elements(tree);
    let Some(base) = all.iter().find(|element| key_of(element) == Some(key)) else {
        return Vec::new();
    };
    let base_path = path_of(base).unwrap_or_default().to_string();
    let prefix = format!("{base_path}/");
    let mut out = Vec::new();
    if let Some(text) = text_of(base) {
        out.push(text.to_string());
    }
    for element in &all {
        if path_of(element).is_some_and(|path| path.starts_with(&prefix)) {
            if let Some(text) = text_of(element) {
                out.push(text.to_string());
            }
        }
    }
    out
}

fn assert_no_text_contains(tree: &str, needle: &str, why: &str) {
    let haystack = joined_text(tree).to_lowercase();
    assert!(
        !haystack.contains(&needle.to_lowercase()),
        "{why}: tree text must not contain {needle:?}\ntext:\n{}",
        joined_text(tree)
    );
}

fn truncate(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_string();
    }
    let half = max / 2;
    let head: String = text.chars().take(half).collect();
    let tail: String = text
        .chars()
        .rev()
        .take(half)
        .collect::<String>()
        .chars()
        .rev()
        .collect();
    format!("{head}\n…[truncated]…\n{tail}")
}

fn card_keys(tree: &str) -> BTreeSet<String> {
    keys_with_prefix(tree, "card-")
        .into_iter()
        .filter(|key| !key.contains(':'))
        .collect()
}

fn assert_no_old_history_keys(tree: &str) {
    for key in [
        "history-scope",
        "history-breadcrumb",
        "history-range-status",
        "history-follow",
        "history-layers",
        "history-origins",
        "history-working-tree",
        "history-previous",
        "history-next",
        "history-anchor",
        "history-branch-filter",
        "history-paths-title",
        "history-strip",
    ] {
        assert_no_key(tree, key);
    }
    for prefix in ["history-row:", "history-version:"] {
        let found = keys_with_prefix(tree, prefix);
        assert!(
            found.is_empty(),
            "expected no legacy {prefix:?} keys, found {found:?}\ntree (truncated):\n{}",
            truncate(tree, 4000)
        );
    }
}

/// Pill badges render as a rounded container (`radius >= 8`, height <= 20)
/// wider than the circular 18x18 expand chips.
fn pill_containers(tree: &str) -> Vec<Value> {
    elements(tree)
        .into_iter()
        .filter(|element| {
            let Some(rect) = rect_of(element) else {
                return false;
            };
            let radius = element.get("radius").and_then(Value::as_f64).unwrap_or(0.0);
            radius >= 8.0 && rect[3] <= 20.0 && rect[2] > 24.0
        })
        .collect()
}

// ---------------------------------------------------------------------------
// 1. No left rail / node panel; full-width graph canvas
// ---------------------------------------------------------------------------

#[test]
fn baseline_has_no_left_rail_or_node_panel() {
    let scratch = TempDir::new("stage2-no-rail");
    let tree = tree_of(&scratch, "base.json");

    assert_no_key(&tree, "left-grip");
    for prefix in ["rail-", "hidden-"] {
        let found = keys_with_prefix(&tree, prefix);
        assert!(
            found.is_empty(),
            "expected no {prefix:?} keys in the Stage 2 shell, found {} ({:?})\ntree (truncated):\n{}",
            found.len(),
            found.iter().take(8).collect::<Vec<_>>(),
            truncate(&tree, 4000)
        );
    }

    // No node-list panel headings from the removed left rail.
    let all_text = texts(&tree);
    assert!(
        !all_text.iter().any(|text| text == "nodes"),
        "the old node-list panel heading must be gone\ntexts: {:?}",
        all_text
    );
    assert!(
        !all_text.iter().any(|text| text == "collapsed"),
        "the old collapsed-nodes list heading must be gone\ntexts: {:?}",
        all_text
    );
    assert!(
        all_text
            .iter()
            .any(|text| text.contains("graph") || text.contains("storage")),
        "the graph still renders store cards\ntexts: {:?}",
        all_text
    );
}

#[test]
fn graph_canvas_occupies_the_removed_left_rail_space() {
    let scratch = TempDir::new("stage2-canvas");
    let tree = tree_of(&scratch, "base.json");
    let snap = snapshot(&tree);
    let canvas = snap
        .rect_by_key("graph-canvas")
        .expect("graph-canvas must exist");
    let right_grip = snap
        .rect_by_key("right-grip")
        .expect("right-grip must exist");

    assert!(
        canvas.x <= 6.0,
        "the canvas must start at the window's left edge instead of after a 300px rail: {canvas:?}"
    );
    assert!(
        canvas.w >= 1000.0,
        "at 1440x900 the full-width canvas must reclaim the ~305px left rail + grip \
         (old width 750, got {canvas:?})"
    );
    assert!(
        right_grip.x >= 900.0,
        "the right inspector rail/grip stays on the right: {right_grip:?}"
    );
    assert!(
        canvas.right() <= right_grip.x + 1.0,
        "canvas ({canvas:?}) must end at the right grip ({right_grip:?})"
    );

    // Inspector still present in the right rail.
    assert_key(&tree, "inspector-tab-details");
    assert_key(&tree, "inspector-tab-rationale");
}

/// Selection and keyboard navigation work without the rail: card tap, j/k,
/// search-Enter, and the inspector.
#[test]
fn selection_and_navigation_work_without_the_rail() {
    let scratch = TempDir::new("stage2-nav");
    let tree = tree_of(&scratch, "base.json");
    let snap = snapshot(&tree);
    let cards = card_keys(&tree);
    assert!(!cards.is_empty(), "fixture must render cards");

    // Pick a card with its centre outside the history overlay so the press is
    // unambiguous, then close the overlay is not needed.
    let overlay = snap.rect_by_key("history-overlay");
    let card = snap
        .elements
        .iter()
        .filter_map(|element| {
            let key = element.key.as_deref()?;
            if !key.starts_with("card-") || key.contains(':') {
                return None;
            }
            let rect = element.rect;
            let cx = rect.x + rect.w / 2.0;
            let uncovered = overlay.is_none_or(|ov| cx > ov.x + ov.w + 4.0);
            uncovered.then(|| key.to_string())
        })
        .next()
        .expect("fixture must show a card beyond the left overlay");
    let card_id = card.trim_start_matches("card-").to_string();

    // Card tap selects and fills the inspector.
    let tapped = keyed(
        &scratch,
        "tapped",
        &[json!({"t": 0.1, "type": "tap", "key": card})],
    );
    let tap_snap = snapshot(&tapped);
    assert!(
        !texts(&tapped).iter().any(|text| text == "no node selected"),
        "tapping a card must select it without the rail"
    );
    assert!(
        texts(&tapped).iter().any(|text| text == &card_id),
        "the inspector must show the tapped node id {card_id:?}"
    );
    assert_key(&tapped, "inspector-details");
    let _ = tap_snap;

    // j / k walk visible nodes.
    let walked = keyed(
        &scratch,
        "walked",
        &[
            json!({"t": 0.1, "type": "tap", "key": card}),
            json!({"t": 0.3, "type": "key", "name": "j"}),
        ],
    );
    let next_id = cards
        .iter()
        .map(|key| key.trim_start_matches("card-").to_string())
        .find(|id| texts(&walked).iter().any(|text| text == id))
        .expect("j must select another node and show it in the inspector");
    assert_ne!(next_id, card_id, "j must move to a different visible node");

    // Search Enter selects a matching node without any rail rows.
    let searched = keyed(
        &scratch,
        "searched",
        &[
            json!({"t": 0.1, "type": "key", "name": "/"}),
            json!({"t": 0.2, "type": "type", "text": "objective", "every": 0.01}),
            json!({"t": 0.4, "type": "key", "name": "Enter"}),
        ],
    );
    assert_key(&searched, "inspector-details");
    let details = texts_under_key(&searched, "inspector-details").join("\n");
    assert!(
        details.to_lowercase().contains("objective")
            || details.contains(&card_id)
            || texts(&searched)
                .iter()
                .any(|text| text.to_lowercase().contains("objective")),
        "search Enter must select a matching card and show it in the inspector\n{details}"
    );
}

// ---------------------------------------------------------------------------
// 2. History overlay shell
// ---------------------------------------------------------------------------

#[test]
fn history_overlay_starts_open_and_has_shell_keys() {
    let scratch = TempDir::new("stage2-overlay-open");
    let tree = tree_of(&scratch, "base.json");

    assert_key(&tree, "history-overlay");
    assert_key(&tree, "history-button");
    assert_key(&tree, "history-close");
    let overlay_text = texts_under_key(&tree, "history-overlay").join(" ");
    assert!(
        overlay_text.to_lowercase().contains("history"),
        "the overlay shell should name itself History, got {overlay_text:?}"
    );

    let history_scene = scene_tree(&scratch, "history");
    assert_key(&history_scene, "history-overlay");
}

#[test]
fn history_overlay_toggles_with_h_button_and_close() {
    let scratch = TempDir::new("stage2-overlay-toggle");
    let base = tree_of(&scratch, "base.json");
    assert_key(&base, "history-overlay");

    let closed_by_h = keyed(
        &scratch,
        "closed-h",
        &[json!({"t": 0.1, "type": "key", "name": "h"})],
    );
    assert_no_key(&closed_by_h, "history-overlay");
    assert_key(&closed_by_h, "history-button");

    let reopened_by_h = keyed(
        &scratch,
        "reopened-h",
        &[
            json!({"t": 0.1, "type": "key", "name": "h"}),
            json!({"t": 0.3, "type": "key", "name": "h"}),
        ],
    );
    assert_key(&reopened_by_h, "history-overlay");

    let closed_by_button = keyed(
        &scratch,
        "closed-button",
        &[json!({"t": 0.1, "type": "tap", "key": "history-button"})],
    );
    assert_no_key(&closed_by_button, "history-overlay");

    let closed_by_close = keyed(
        &scratch,
        "closed-close",
        &[json!({"t": 0.1, "type": "tap", "key": "history-close"})],
    );
    assert_no_key(&closed_by_close, "history-overlay");
}

#[test]
fn history_shortcut_h_is_ignored_while_typing_in_search() {
    let scratch = TempDir::new("stage2-overlay-typing");
    let tree = keyed(
        &scratch,
        "typed-h",
        &[
            json!({"t": 0.1, "type": "key", "name": "/"}),
            json!({"t": 0.2, "type": "type", "text": "h", "every": 0.01}),
        ],
    );
    let snap = snapshot(&tree);
    let search = snap
        .element_by_key("search")
        .and_then(|element| element.text.as_deref())
        .unwrap_or("");
    assert_eq!(search, "h", "typing h must reach the focused search field");
    assert_key(&tree, "history-overlay");
}

#[test]
fn history_overlay_is_non_modal_and_does_not_shift_the_canvas() {
    let scratch = TempDir::new("stage2-overlay-nonmodal");
    let base = tree_of(&scratch, "base.json");
    let base_snap = snapshot(&base);
    let base_canvas = base_snap
        .rect_by_key("graph-canvas")
        .expect("graph-canvas exists");
    let overlay = base_snap
        .rect_by_key("history-overlay")
        .expect("history-overlay exists");

    // Toggling the overlay leaves the canvas rect (and card layout) unchanged.
    let closed = keyed(
        &scratch,
        "closed",
        &[json!({"t": 0.1, "type": "key", "name": "h"})],
    );
    let closed_snap = snapshot(&closed);
    let closed_canvas = closed_snap
        .rect_by_key("graph-canvas")
        .expect("graph-canvas after close");
    assert!(
        (closed_canvas.x - base_canvas.x).abs() < 0.5
            && (closed_canvas.y - base_canvas.y).abs() < 0.5
            && (closed_canvas.w - base_canvas.w).abs() < 0.5
            && (closed_canvas.h - base_canvas.h).abs() < 0.5,
        "toggling the history overlay must not shift the graph canvas: {base_canvas:?} -> {closed_canvas:?}"
    );
    assert_eq!(
        card_keys(&base),
        card_keys(&closed),
        "closing the overlay must not change the rendered cards"
    );

    // A card outside the overlay stays clickable while the overlay is open.
    let card = base_snap
        .elements
        .iter()
        .filter_map(|element| {
            let key = element.key.as_deref()?;
            if !key.starts_with("card-") || key.contains(':') {
                return None;
            }
            let rect = element.rect;
            let cx = rect.x + rect.w / 2.0;
            (cx > overlay.x + overlay.w + 4.0).then(|| key.to_string())
        })
        .next()
        .expect("fixture must show a card outside the left overlay");
    let card_id = card.trim_start_matches("card-").to_string();
    let tapped = keyed(
        &scratch,
        "tapped-through",
        &[json!({"t": 0.1, "type": "tap", "key": card})],
    );
    assert_key(&tapped, "history-overlay");
    assert!(
        texts(&tapped).iter().any(|text| text == &card_id),
        "a card outside the overlay must remain clickable while the overlay is open"
    );
}

#[test]
fn history_overlay_has_no_legacy_controls_or_filler() {
    let scratch = TempDir::new("stage2-overlay-clean");
    let tree = scene_tree(&scratch, "history");

    assert_no_old_history_keys(&tree);

    let all = texts(&tree);
    let joined = all.join("\n").to_lowercase();
    for filler in [
        "scope:",
        "range: final",
        "range: provisional",
        "follow: on",
        "follow: off",
        "layers: on",
        "origins: on",
        "changed paths",
        "filter branches",
    ] {
        assert!(
            !joined.contains(filler),
            "legacy history filler {filler:?} must be removed\ntexts:\n{}",
            all.join("\n")
        );
    }
    assert!(
        !all.iter().any(|text| text.starts_with("branch ")),
        "the legacy branch button list must be removed\ntexts: {:?}",
        all
    );
}

#[test]
fn overlay_slot_is_shared_with_compare_and_conflict() {
    let scratch = TempDir::new("stage2-slot");
    let base = tree_of(&scratch, "base.json");
    let base_canvas = snapshot(&base)
        .rect_by_key("graph-canvas")
        .expect("graph-canvas exists");
    assert_key(&base, "history-overlay");

    // Compare opens in the overlay slot, hiding history; closing restores it.
    let compare = keyed(
        &scratch,
        "compare-open",
        &[json!({"t": 0.1, "type": "key", "name": "d"})],
    );
    assert_key(&compare, "diff-mode");
    assert_no_key(&compare, "history-overlay");
    assert_no_key(&compare, "conflict-mode");
    let compare_canvas = snapshot(&compare)
        .rect_by_key("graph-canvas")
        .expect("graph remains visible behind compare");
    assert!(
        (compare_canvas.x - base_canvas.x).abs() < 0.5
            && (compare_canvas.w - base_canvas.w).abs() < 0.5,
        "compare uses the left overlay slot; it must not shrink the canvas: \
         base {base_canvas:?}, compare {compare_canvas:?}"
    );
    let compare_closed = keyed(
        &scratch,
        "compare-closed",
        &[
            json!({"t": 0.1, "type": "key", "name": "d"}),
            json!({"t": 0.3, "type": "key", "name": "d"}),
        ],
    );
    assert_no_key(&compare_closed, "diff-mode");
    assert_key(&compare_closed, "history-overlay");

    // Conflict uses the same slot and restores the history overlay on close.
    let conflict = keyed(
        &scratch,
        "conflict-open",
        &[json!({"t": 0.1, "type": "key", "name": "c"})],
    );
    assert_key(&conflict, "conflict-mode");
    assert_no_key(&conflict, "history-overlay");
    assert_no_key(&conflict, "diff-mode");
    let conflict_closed = keyed(
        &scratch,
        "conflict-closed",
        &[
            json!({"t": 0.1, "type": "key", "name": "c"}),
            json!({"t": 0.3, "type": "key", "name": "c"}),
        ],
    );
    assert_no_key(&conflict_closed, "conflict-mode");
    assert_key(&conflict_closed, "history-overlay");

    // Existing compare/conflict surface keys remain.
    assert_key(&compare, "diff-side-from");
    assert_key(&compare, "diff-side-to");
    assert_key(&conflict, "conflict-list");
}

// ---------------------------------------------------------------------------
// 3. Canonical control homes / duplication removed
// ---------------------------------------------------------------------------

#[test]
fn toolbar_exposes_canonical_controls_and_conditional_ones() {
    let scratch = TempDir::new("stage2-toolbar");
    let base = tree_of(&scratch, "base.json");

    for key in [
        "search",
        "history-button",
        "diff-button",
        "actions-button",
        "filters-button",
        "settings-button",
        "reload-button",
        "right-grip",
        "drawer-grip",
        "drawer-toggle",
    ] {
        assert_key(&base, key);
    }
    assert_no_key(&base, "left-grip");
    assert_no_key(&base, "reset-button");
    assert_no_key(&base, "conflicts-button");

    // Conflict mode exposes the toolbar conflict indicator even at count 0.
    let conflict = scene_tree(&scratch, "conflict");
    assert_key(&conflict, "conflicts-button");
}

#[test]
fn reset_button_only_appears_when_manual_card_positions_exist() {
    let scratch = TempDir::new("stage2-reset");
    let base = tree_of(&scratch, "base.json");
    assert_no_key(&base, "reset-button");

    let snap = snapshot(&base);
    let canvas = snap
        .rect_by_key("graph-canvas")
        .expect("graph-canvas exists");
    let overlay = snap.rect_by_key("history-overlay");
    let card = snap
        .elements
        .iter()
        .filter_map(|element| {
            let key = element.key.as_deref()?;
            if !key.starts_with("card-") || key.contains(':') {
                return None;
            }
            let rect = element.rect;
            let cx = rect.x + rect.w / 2.0;
            let cy = rect.y + rect.h / 2.0;
            let in_canvas =
                cx >= canvas.x && cx <= canvas.right() && cy >= canvas.y && cy <= canvas.bottom();
            let uncovered = overlay.is_none_or(|ov| cx > ov.x + ov.w + 4.0);
            (in_canvas && uncovered).then(|| key.to_string())
        })
        .next()
        .expect("fixture must show an uncovered card in the canvas");

    let dragged = keyed(
        &scratch,
        "dragged",
        &[json!({
            "t": 0.1,
            "type": "drag",
            "key": card,
            "dx": 40,
            "dy": 30,
            "dur": 0.1
        })],
    );
    assert_key(&dragged, "reset-button");

    // Reset drops the manual positions, so the conditional control hides again.
    let reset = keyed(
        &scratch,
        "reset",
        &[
            json!({
                "t": 0.1,
                "type": "drag",
                "key": card,
                "dx": 40,
                "dy": 30,
                "dur": 0.1
            }),
            json!({"t": 0.4, "type": "tap", "key": "reset-button"}),
        ],
    );
    assert_no_key(&reset, "reset-button");
}

#[test]
fn actions_menu_has_no_diff_or_conflicts_duplicates() {
    let scratch = TempDir::new("stage2-actions");
    let tree = keyed(
        &scratch,
        "actions",
        &[json!({"t": 0.1, "type": "tap", "key": "actions-button"})],
    );
    assert_key(&tree, "actions-menu");
    assert_key(&tree, "action-expand-all");
    assert_key(&tree, "action-collapse-all");
    assert!(
        keys(&tree).iter().any(|key| key.starts_with("action-")
            && key != "action-expand-all"
            && key != "action-collapse-all"),
        "the actions menu must keep the deccy action rows\ntree (truncated):\n{}",
        truncate(&tree, 4000)
    );
    assert_no_key(&tree, "action-diff");
    assert_no_key(&tree, "action-conflicts");

    let actions_text = texts_under_key(&tree, "actions-menu").join("\n");
    assert!(
        actions_text.contains("expand all") && actions_text.contains("collapse all"),
        "expand/collapse all remain in the actions menu: {actions_text}"
    );
    assert!(
        !actions_text.to_lowercase().contains("conflicts"),
        "conflicts must not be duplicated in the actions menu: {actions_text}"
    );
}

#[test]
fn filters_menu_is_filters_only_and_settings_owns_layout_toggles() {
    let scratch = TempDir::new("stage2-filters");
    let filters = scene_tree(&scratch, "filters");
    assert_key(&filters, "filters-menu");
    for key in ["filter-stale", "filter-drift", "filter-problems"] {
        assert_key(&filters, key);
    }
    assert_no_key(&filters, "filter-hide-connectors");
    assert_no_key(&filters, "filter-group-by-type");
    let filter_text = texts_under_key(&filters, "filters-menu").join("\n");
    assert!(
        filter_text.to_lowercase().contains("clear filters"),
        "filters menu keeps clear filters: {filter_text}"
    );
    assert!(
        !filter_text.to_lowercase().contains("hide connectors"),
        "hide connectors belongs only to settings: {filter_text}"
    );
    assert!(
        !filter_text.to_lowercase().contains("group by type"),
        "group by type belongs only to settings: {filter_text}"
    );

    let settings = scene_tree(&scratch, "settings");
    assert_key(&settings, "settings-dialog");
    assert_key(&settings, "open-settings-json");
    let settings_text = texts_under_key(&settings, "settings-dialog")
        .join("\n")
        .to_lowercase();
    for expected in [
        "hide connectors",
        "group by type",
        "group layout",
        "agent command",
        "settings.json",
    ] {
        assert!(
            settings_text.contains(expected),
            "settings modal must keep {expected:?}\ntext:\n{settings_text}"
        );
    }
}

#[test]
fn old_history_shortcuts_l_o_b_no_longer_toggle_removed_controls() {
    let scratch = TempDir::new("stage2-old-keys");
    let tree = keyed(
        &scratch,
        "lob",
        &[
            json!({"t": 0.1, "type": "key", "name": "l"}),
            json!({"t": 0.2, "type": "key", "name": "o"}),
            json!({"t": 0.3, "type": "key", "name": "b"}),
        ],
    );
    assert_key(&tree, "history-overlay");
    assert_no_old_history_keys(&tree);
    assert_no_key(&tree, "history-branch-filter");
    let joined = joined_text(&tree).to_lowercase();
    for filler in ["layers:", "origins:", "filter branches", "branch filter"] {
        assert!(
            !joined.contains(filler),
            "old l/o/b shortcuts must not bring back {filler:?}"
        );
    }
}

// ---------------------------------------------------------------------------
// 4. Graph header, status bar, helper filler and pills removed
// ---------------------------------------------------------------------------

#[test]
fn graph_header_is_gone() {
    let scratch = TempDir::new("stage2-header");
    let tree = tree_of(&scratch, "base.json");
    let snap = snapshot(&tree);
    let canvas = snap
        .rect_by_key("graph-canvas")
        .expect("graph-canvas exists");
    let all = elements(&tree);

    let header_texts: Vec<&str> = all
        .iter()
        .filter_map(|element| {
            let text = text_of(element)?;
            let rect = rect_of(element)?;
            (rect[1] < canvas.y as f64 + 1.0).then_some(text)
        })
        .collect();
    for forbidden in ["graph", "fit", "−", "+"] {
        assert!(
            !header_texts.iter().any(|text| *text == forbidden),
            "graph header text {forbidden:?} must be gone; top-area texts: {header_texts:?}"
        );
    }
    let texts_all = texts(&tree);
    for text in &texts_all {
        assert!(
            !(text.ends_with(" cards") || text.ends_with(" visible")),
            "card/visible count labels must be removed, found {text:?}"
        );
        let is_percent = text
            .strip_suffix('%')
            .and_then(|number| number.trim().parse::<f32>().ok())
            .is_some();
        assert!(
            !is_percent,
            "zoom percentage header text must be removed, found {text:?}"
        );
    }
    assert!(
        !texts_all.iter().any(|text| text == "graph"),
        "the old graph title must be gone"
    );
}

#[test]
fn status_bar_has_no_numeric_counts_or_history_strip() {
    let scratch = TempDir::new("stage2-status");
    let tree = tree_of(&scratch, "base.json");
    let snap = snapshot(&tree);
    let status_top = (snap.viewport.1 - 40.0) as f64;

    assert_no_key(&tree, "history-strip");
    assert_no_key(&tree, "history-strip-label");

    let mut status_texts = Vec::new();
    for element in elements(&tree) {
        let (Some(text), Some(rect)) = (text_of(&element), rect_of(&element)) else {
            continue;
        };
        if rect[1] >= status_top {
            status_texts.push(text.to_string());
        }
        let lower = text.to_lowercase();
        for forbidden in [
            "97 nodes",
            "37 decisions",
            "60 connectors",
            "nodes ·",
            "decisions ·",
            "connectors ·",
        ] {
            assert!(
                !lower.contains(forbidden),
                "numeric status/count dump {forbidden:?} must be removed, found {text:?}"
            );
        }
    }
    assert!(
        !status_texts.iter().any(|text| {
            let lower = text.to_lowercase();
            lower.contains("stale") || lower.contains("drift") || lower.contains("problems")
        }),
        "status bar must not dump stale/drift/problem counts: {status_texts:?}"
    );
    assert_key(&tree, "drawer-toggle");
}

#[test]
fn empty_and_helper_filler_text_is_removed() {
    let scratch = TempDir::new("stage2-filler");
    let base = tree_of(&scratch, "base.json");
    for filler in [
        "j / k to walk the store",
        "select a node to see its changes",
        "run an action from the actions menu or press v",
        "no warnings",
    ] {
        assert_no_text_contains(&base, filler, "baseline shell");
    }

    // Selecting a clean node whose warning strip would have said "no warnings"
    // (the fixture's `intent: objective` decision has a rationale and no issues).
    let selected = keyed(
        &scratch,
        "selected-clean",
        &[
            json!({"t": 0.1, "type": "key", "name": "/"}),
            json!({"t": 0.2, "type": "type", "text": "objective", "every": 0.01}),
            json!({"t": 0.4, "type": "key", "name": "Enter"}),
        ],
    );
    assert_key(&selected, "inspector-details");
    assert_no_text_contains(&selected, "no warnings", "selected clean node inspector");
    assert_no_text_contains(&selected, "j / k to walk the store", "selected inspector");

    // Drawer Outputs empty state keeps concise status only.
    let drawer = scene_tree(&scratch, "drawer");
    assert_key(&drawer, "drawer-tab-Outputs");
    assert_no_text_contains(
        &drawer,
        "run an action from the actions menu or press v",
        "drawer outputs empty state",
    );
    assert_no_text_contains(&drawer, "no warnings", "drawer shell");

    // Compare with no selected node keeps concise state only.
    let compare = scene_tree(&scratch, "compare");
    assert_no_text_contains(
        &compare,
        "select a node to see its changes",
        "compare changes pane empty state",
    );
    assert_no_text_contains(&compare, "j / k to walk the store", "compare inspector");
}

#[test]
fn pill_badges_are_replaced_with_plain_text() {
    let scratch = TempDir::new("stage2-pills");
    let base = tree_of(&scratch, "base.json");
    let base_pills = pill_containers(&base);
    assert!(
        base_pills.is_empty(),
        "baseline graph header pills must be gone; found {} pill containers",
        base_pills.len()
    );

    let compare = scene_tree(&scratch, "compare");
    let pills = pill_containers(&compare);
    assert!(
        pills.is_empty(),
        "diff count badges must not be pill containers; found {}",
        pills.len()
    );
    // The semantic count labels remain as plain text.
    let compare_text = joined_text(&compare).to_lowercase();
    for label in ["added", "removed", "changed"] {
        assert!(
            compare_text.contains(label),
            "diff counts should stay as plain text semantic labels ({label:?})"
        );
    }

    let agent = scene_tree(&scratch, "agent");
    let agent_pills = pill_containers(&agent);
    assert!(
        agent_pills.is_empty(),
        "agent composer selection count must be plain text, not a pill; found {}",
        agent_pills.len()
    );
}

/// Source-level guard: no view module calls the old `widgets::badge` pill
/// helper (the helper definition itself may remain until Stage 3A).
#[test]
fn view_modules_do_not_call_badge_pill_helper() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let ui_dir = root.join("src/ui");
    let mut files = vec![root.join("src/ui.rs")];
    for entry in fs::read_dir(&ui_dir).expect("read src/ui") {
        let path = entry.expect("dir entry").path();
        if path.extension().is_some_and(|ext| ext == "rs")
            && path.file_name().and_then(|name| name.to_str()) != Some("widgets.rs")
        {
            files.push(path);
        }
    }
    let mut failures = Vec::new();
    for path in files {
        let source = fs::read_to_string(&path).expect("read view module");
        for (index, line) in source.lines().enumerate() {
            let code = line.split("//").next().unwrap_or("");
            if code.contains("badge(") {
                failures.push(format!("{}:{}: {}", path.display(), index + 1, line.trim()));
            }
        }
    }
    assert!(
        failures.is_empty(),
        "Stage 2 removes widgets::badge pill usage from view modules:\n{}",
        failures.join("\n")
    );
}

// ---------------------------------------------------------------------------
// Judge additions: remaining Stage 2 edge cases
// ---------------------------------------------------------------------------

use std::process::Command;

fn script_tree_at(
    scratch: &TempDir,
    name: &str,
    size: &str,
    events: &[Value],
    extra: &[&str],
) -> String {
    let script = Value::Array(events.to_vec()).to_string();
    let path = write_script(scratch, &format!("{name}.script.json"), &script);
    let mut args = vec!["--script", path.to_str().expect("utf-8 script path")];
    args.extend_from_slice(extra);
    tree_at(
        scratch,
        &format!("{name}.tree.json"),
        Path::new(STORE),
        size,
        &args,
    )
}

fn script_tree_with_env(
    scratch: &TempDir,
    name: &str,
    events: &[Value],
    extra: &[&str],
    envs: &[(&str, &str)],
) -> String {
    let script = Value::Array(events.to_vec()).to_string();
    let path = write_script(scratch, &format!("{name}.script.json"), &script);
    let tree = scratch.file(&format!("{name}.tree.json"));
    let mut command = Command::new(env!("CARGO_BIN_EXE_deccy-gui"));
    command.arg("--tree").arg(&tree).arg("--script").arg(&path);
    for arg in extra {
        command.arg(arg);
    }
    for (key, value) in envs {
        command.env(key, value);
    }
    command.arg("--size").arg(VIEWPORT).arg(STORE);
    let out = command.output().expect("run deccy-gui binary");
    assert!(
        out.status.success(),
        "deccy-gui --tree exited with {:?}\nstderr:\n{}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );
    fs::read_to_string(&tree).expect("read the written element tree")
}

fn card_widths(tree: &str) -> std::collections::BTreeMap<String, f64> {
    elements(tree)
        .iter()
        .filter_map(|element| {
            let key = key_of(element)?;
            if !key.starts_with("card-") || key.contains(':') {
                return None;
            }
            let rect = rect_of(element)?;
            Some((key.to_string(), rect[2]))
        })
        .collect()
}

/// `h` must only toggle the history overlay outside text entry: editing a
/// buffer or typing into a live terminal must receive the key, not close the
/// overlay.
#[test]
fn history_shortcut_h_is_ignored_while_typing_in_editor_and_terminal() {
    let scratch = TempDir::new("stage2-h-editor-terminal");

    let editor = script_tree(
        &scratch,
        "editor-h",
        &[
            json!({"t": 0.1, "type": "tap", "key": "open-settings-json"}),
            json!({"t": 0.4, "type": "type", "text": "h", "every": 0.01}),
        ],
        &["--scene", "settings"],
    );
    assert_key(&editor, "code-editor");
    assert!(
        has_key(&editor, "history-overlay"),
        "typing h into the editor must not toggle the history overlay"
    );

    let terminal = script_tree_with_env(
        &scratch,
        "terminal-h",
        &[
            json!({"t": 0.1, "type": "tap", "key": "drawer-tab-Terminal"}),
            json!({"t": 0.3, "type": "type", "text": "h", "every": 0.01}),
        ],
        &[],
        &[("SHELL", "/bin/sh")],
    );
    assert_key(&terminal, "terminal-pane");
    assert!(
        has_key(&terminal, "history-overlay"),
        "typing h into the terminal must not toggle the history overlay"
    );
}

/// The overlay slot and the full-width canvas stay aligned at every required
/// viewport, toggling `h` never shifts cards, and resizing the right rail
/// updates the canvas/fit width without moving or clipping the overlay.
#[test]
fn overlay_and_canvas_geometry_hold_across_viewports_and_right_rail_resize() {
    let scratch = TempDir::new("stage2-geometry");

    for (size, width, height) in [
        ("1440x900", 1440.0_f32, 900.0_f32),
        ("1100x720", 1100.0_f32, 720.0_f32),
        ("900x600", 900.0_f32, 600.0_f32),
    ] {
        let tree = tree_at(
            &scratch,
            &format!("geometry-{size}.json"),
            Path::new(STORE),
            size,
            &[],
        );
        let snap = snapshot(&tree);
        let canvas = snap.rect_by_key("graph-canvas").expect("graph-canvas");
        let overlay = snap
            .rect_by_key("history-overlay")
            .expect("history-overlay");
        let slot = snap.rect_by_key("overlay-slot").expect("overlay-slot");
        let grip = snap.rect_by_key("right-grip").expect("right-grip");
        let close = snap.rect_by_key("history-close").expect("history-close");

        assert!(
            (canvas.x - 0.0).abs() < 0.5,
            "{size}: canvas starts at the left edge"
        );
        assert!(
            (canvas.right() - grip.x).abs() < 0.5,
            "{size}: canvas ends at the right grip: {canvas:?} vs {grip:?}"
        );
        assert!(
            (canvas.w - (width - 380.0 - 5.0)).abs() < 0.5,
            "{size}: canvas width must be window minus right rail and grip: {canvas:?}"
        );
        assert!(
            (canvas.bottom() - (height - 62.0)).abs() < 1.0,
            "{size}: canvas height must sit between toolbar and drawer/status: {canvas:?}"
        );
        assert!((slot.x - 0.0).abs() < 0.5 && (slot.y - canvas.y).abs() < 0.5);
        assert!((overlay.x - canvas.x).abs() < 0.5 && (overlay.y - canvas.y).abs() < 0.5);
        assert!((overlay.w - 300.0).abs() < 0.5 && (overlay.h - canvas.h).abs() < 0.5);
        assert!(
            overlay.right() <= canvas.right() + 0.5,
            "{size}: overlay must not spill past the canvas"
        );
        assert!(
            close.right() <= canvas.right() + 0.5,
            "{size}: history close control must stay inside the canvas: {close:?} vs {canvas:?}"
        );

        let closed = script_tree_at(
            &scratch,
            &format!("closed-{size}"),
            size,
            &[json!({"t": 0.1, "type": "key", "name": "h"})],
            &[],
        );
        let closed_snap = snapshot(&closed);
        let closed_canvas = closed_snap
            .rect_by_key("graph-canvas")
            .expect("graph-canvas");
        assert!(
            (closed_canvas.x - canvas.x).abs() < 0.5
                && (closed_canvas.y - canvas.y).abs() < 0.5
                && (closed_canvas.w - canvas.w).abs() < 0.5
                && (closed_canvas.h - canvas.h).abs() < 0.5,
            "{size}: toggling the history overlay must not shift the canvas: {canvas:?} -> {closed_canvas:?}"
        );
        assert_eq!(
            card_widths(&tree),
            card_widths(&closed),
            "{size}: toggling the history overlay must keep cards at the same fitted geometry"
        );
    }

    // Right rail resize: narrowing the rail widens the canvas by exactly the
    // drag delta, keeps the fit camera in sync, and leaves the overlay docked
    // at the canvas origin with its close control inside the canvas.
    for (size, dx, base_width) in [
        ("1100x720", 120.0_f32, 715.0_f32),
        ("900x600", 60.0_f32, 515.0_f32),
    ] {
        let base = tree_at(
            &scratch,
            &format!("rail-base-{size}.json"),
            Path::new(STORE),
            size,
            &[],
        );
        let base_cards = card_widths(&base);
        let resized = script_tree_at(
            &scratch,
            &format!("rail-resized-{size}"),
            size,
            &[json!({
                "t": 0.1,
                "type": "drag",
                "key": "right-grip",
                "dx": dx,
                "dy": 0.0,
                "dur": 0.1
            })],
            &[],
        );
        let base_snap = snapshot(&base);
        let resized_snap = snapshot(&resized);
        let base_canvas = base_snap.rect_by_key("graph-canvas").expect("base canvas");
        let canvas = resized_snap
            .rect_by_key("graph-canvas")
            .expect("resized canvas");
        let grip = resized_snap.rect_by_key("right-grip").expect("right-grip");
        let overlay = resized_snap
            .rect_by_key("history-overlay")
            .expect("history-overlay");
        let close = resized_snap
            .rect_by_key("history-close")
            .expect("history-close");
        assert!(
            (base_canvas.w - base_width).abs() < 0.5,
            "{size}: baseline canvas width should match the viewport math: {base_canvas:?}"
        );
        assert!(
            (canvas.w - (base_canvas.w + dx)).abs() < 0.5,
            "{size}: right rail drag {dx} must change the canvas width by exactly that amount: {base_canvas:?} -> {canvas:?}"
        );
        assert!((canvas.right() - grip.x).abs() < 0.5);
        assert!((overlay.x - canvas.x).abs() < 0.5 && (overlay.w - 300.0).abs() < 0.5);
        assert!(overlay.right() <= canvas.right() + 0.5);
        assert!(close.right() <= canvas.right() + 0.5);
        let resized_cards = card_widths(&resized);
        assert_eq!(
            resized_cards.keys().collect::<Vec<_>>(),
            base_cards.keys().collect::<Vec<_>>(),
            "{size}: right rail resize must keep the same visible card set"
        );
        let first = resized_cards
            .keys()
            .find(|key| base_cards[*key] > 0.0)
            .expect("fixture renders cards");
        assert!(
            resized_cards[first] > base_cards[first] * 1.05,
            "{size}: fit mode must refit larger after the canvas widens: {} -> {}",
            base_cards[first],
            resized_cards[first]
        );
    }
}

/// Compare and conflict overlays occupy the same slot and align their content
/// at 900x600 (the narrowest required viewport); the conflict workspace starts
/// exactly after the overlay and stays within the canvas.
#[test]
fn compare_and_conflict_overlays_align_at_the_smallest_viewport() {
    let scratch = TempDir::new("stage2-small-overlays");
    let base = tree_at(&scratch, "base-900.json", Path::new(STORE), "900x600", &[]);
    let base_snap = snapshot(&base);
    let canvas = base_snap.rect_by_key("graph-canvas").expect("graph-canvas");

    for (scene, root_key, extra_keys) in [
        (
            "compare",
            "diff-mode",
            vec![
                "diff-side-from",
                "diff-side-to",
                "diff-history",
                "diff-changelist",
            ],
        ),
        (
            "conflict",
            "conflict-mode",
            vec!["conflict-list", "conflict-document"],
        ),
    ] {
        let tree = tree_at(
            &scratch,
            &format!("{scene}-900.json"),
            Path::new(STORE),
            "900x600",
            &["--scene", scene],
        );
        let snap = snapshot(&tree);
        assert_key(&tree, root_key);
        assert_no_key(&tree, "history-overlay");
        for key in extra_keys {
            assert_key(&tree, key);
        }
        let overlay = snap.rect_by_key(root_key).expect("overlay root");
        assert!((overlay.x - canvas.x).abs() < 0.5 && (overlay.y - canvas.y).abs() < 0.5);
        assert!((overlay.w - 300.0).abs() < 0.5, "{scene}: overlay width");
        assert!(
            overlay.h > 300.0,
            "{scene}: overlay must have usable height at 900x600: {overlay:?}"
        );
        assert!(overlay.right() <= canvas.right() + 0.5);
        if scene == "conflict" {
            let workspace = snap
                .rect_by_key("conflict-document")
                .expect("conflict-document");
            assert!(
                (workspace.x - overlay.right()).abs() < 0.5,
                "conflict workspace must start at the overlay edge: overlay {overlay:?}, workspace {workspace:?}"
            );
            assert!(
                workspace.right() <= canvas.right() + 0.5 && workspace.w > 100.0,
                "conflict workspace must remain beside the overlay inside the canvas: {workspace:?}"
            );
        }
    }
}

/// The filter clear row and every settings control keep stable keys, and the
/// settings toggles remain interactive from the modal.
#[test]
fn filter_clear_and_settings_controls_keep_stable_keys() {
    let scratch = TempDir::new("stage2-filter-settings-keys");
    let filters = scene_tree(&scratch, "filters");
    assert_key(&filters, "filter-clear");
    let cleared = script_tree(
        &scratch,
        "cleared",
        &[
            json!({"t": 0.1, "type": "tap", "key": "filter-stale"}),
            json!({"t": 0.25, "type": "tap", "key": "filter-clear"}),
        ],
        &["--scene", "filters"],
    );
    assert_key(&cleared, "filters-menu");
    let filter_text = texts_under_key(&cleared, "filters-menu");
    assert!(
        !filter_text.iter().any(|text| text == "✓"),
        "clear filters must uncheck every filter: {filter_text:?}"
    );

    let settings = scene_tree(&scratch, "settings");
    for key in [
        "open-settings-json",
        "settings-hide-connectors",
        "settings-group-by-type",
        "settings-group-lanes",
        "settings-group-clusters",
    ] {
        assert_key(&settings, key);
    }
    let toggled = script_tree(
        &scratch,
        "settings-toggled",
        &[
            json!({"t": 0.1, "type": "tap", "key": "settings-hide-connectors"}),
            json!({"t": 0.25, "type": "tap", "key": "settings-group-by-type"}),
        ],
        &["--scene", "settings"],
    );
    assert_key(&toggled, "settings-dialog");
    assert_key(&toggled, "settings-hide-connectors");
}

/// Stage 2 permanently removes the left rail/node panel source, old history
/// panel module and rail/hidden key names, not just their rendered output.
#[test]
fn legacy_left_rail_and_history_panel_source_is_permanently_removed() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let mut files = vec![root.join("src/ui.rs")];
    let mut stack = vec![root.join("src/ui")];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(&dir).expect("read src/ui") {
            let path = entry.expect("dir entry").path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().is_some_and(|ext| ext == "rs") {
                files.push(path);
            }
        }
    }
    files.push(root.join("src/app_state.rs"));
    files.push(root.join("src/main.rs"));

    let forbidden = [
        "left_width",
        "left-grip",
        "rail-",
        "hidden-",
        "history_pane::",
        "mod history_pane",
        "DEFAULT_LEFT_W",
    ];
    let mut failures = Vec::new();
    for path in files {
        let source = fs::read_to_string(&path).expect("read source module");
        for (index, line) in source.lines().enumerate() {
            let code = line.split("//").next().unwrap_or("");
            for token in forbidden {
                if code.contains(token) {
                    failures.push(format!(
                        "{}:{}: {token:?}: {}",
                        path.display(),
                        index + 1,
                        line.trim()
                    ));
                }
            }
        }
    }
    assert!(
        failures.is_empty(),
        "Stage 2 removes legacy rail/history-panel source and keys:\n{}",
        failures.join("\n")
    );
    let widgets = fs::read_to_string(root.join("src/ui/widgets.rs")).expect("read widgets");
    assert!(
        !widgets.contains("pub fn badge"),
        "widgets::badge pill helper must be removed"
    );
}
