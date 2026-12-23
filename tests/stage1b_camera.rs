//! Stage 1B camera/interaction guards.
//!
//! These tests pass on the current (pre-Live-camera) code and must keep passing
//! after the graph camera becomes a live world transform: hit testing, card
//! clicks/context/hover, expand chips, card drag, fit and screen-space overlays
//! all have to follow the transformed camera correctly.

mod common;
mod stage1b_support;

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::time::Duration;

use common::{write_script, Rect, TempDir, TreeSnapshot};
use serde_json::{json, Value};

const STORE: &str = "/deccy-new";
const VIEWPORT: &str = "1440x900";
const TIMEOUT: Duration = Duration::from_secs(60);

fn tree_of(scratch: &TempDir, name: &str, extra: &[&str]) -> String {
    let path = scratch.file(name);
    stage1b_support::gui_tree_bounded(&path, Path::new(STORE), VIEWPORT, extra, TIMEOUT)
}

fn script_tree(scratch: &TempDir, name: &str, script: &str, extra: &[&str]) -> String {
    let script_path = write_script(scratch, &format!("{name}.script.json"), script);
    let mut args = vec!["--script", script_path.to_str().expect("utf-8 script path")];
    args.extend_from_slice(extra);
    tree_of(scratch, &format!("{name}.tree.json"), &args)
}

fn snapshot(tree: &str) -> TreeSnapshot {
    TreeSnapshot::parse(tree)
}

fn canvas_rect(s: &TreeSnapshot) -> Rect {
    s.rect_by_key("graph-canvas")
        .expect("tree must contain the graph canvas")
}

fn card_rects(s: &TreeSnapshot) -> BTreeMap<String, Rect> {
    s.elements
        .iter()
        .filter_map(|element| {
            let key = element.key.as_deref()?;
            key.starts_with("card-")
                .then(|| (key.to_string(), element.rect))
        })
        .collect()
}

fn cards_in_canvas(s: &TreeSnapshot) -> Vec<(String, Rect)> {
    let canvas = canvas_rect(s);
    card_rects(s)
        .into_iter()
        .filter(|(_, rect)| canvas.contains(rect, 0.0) && rect.w >= 4.0 && rect.h >= 4.0)
        .collect()
}

fn first_card_in_canvas(s: &TreeSnapshot) -> (String, Rect) {
    cards_in_canvas(s)
        .into_iter()
        .next()
        .expect("graph must show at least one card fully inside the canvas")
}

fn first_card_with_hover_room(s: &TreeSnapshot) -> (String, Rect) {
    let canvas = canvas_rect(s);
    cards_in_canvas(s)
        .into_iter()
        .find(|(_, rect)| rect.right() + 360.0 < canvas.right())
        .expect("graph must show a card with room for the hover card")
}

fn center(rect: &Rect) -> (f32, f32) {
    (rect.x + rect.w * 0.5, rect.y + rect.h * 0.5)
}

fn point_in_rect(point: (f32, f32), rect: &Rect) -> bool {
    point.0 >= rect.x && point.0 <= rect.right() && point.1 >= rect.y && point.1 <= rect.bottom()
}

fn empty_canvas_point(s: &TreeSnapshot) -> (f32, f32) {
    let canvas = canvas_rect(s);
    let obstacles: Vec<Rect> = s
        .elements
        .iter()
        .filter(|element| {
            element
                .key
                .as_deref()
                .is_some_and(|key| key.starts_with("card-") || key.starts_with("expand-"))
        })
        .map(|element| element.rect)
        .collect();
    for gy in 0..60 {
        for gx in 0..80 {
            let point = (
                canvas.x + 6.0 + gx as f32 * 10.0,
                canvas.y + 6.0 + gy as f32 * 10.0,
            );
            if point.0 > canvas.right() - 6.0 || point.1 > canvas.bottom() - 6.0 {
                continue;
            }
            if !obstacles.iter().any(|rect| point_in_rect(point, rect)) {
                return point;
            }
        }
    }
    panic!("could not find an empty point inside the graph canvas");
}

fn camera_prefix(base: &TreeSnapshot) -> Vec<Value> {
    let (sx, sy) = empty_canvas_point(base);
    vec![
        json!({"t": 0.1, "type": "drag", "x": sx, "y": sy, "dx": 50, "dy": 30, "dur": 0.1}),
        json!({"t": 0.4, "type": "wheel", "key": "graph-canvas", "dy": -120}),
    ]
}

fn script_json(events: &[Value]) -> String {
    // Stage 2: on the git-backed fixture the history overlay starts open on
    // the left; close it first so coordinate interactions reach the graph.
    let mut all = vec![json!({"t": 0.01, "type": "key", "name": "h"})];
    all.extend_from_slice(events);
    Value::Array(all).to_string()
}

fn texts(s: &TreeSnapshot) -> Vec<&str> {
    s.elements
        .iter()
        .filter_map(|element| element.text.as_deref())
        .collect()
}

fn texts_under(s: &TreeSnapshot, parent: &common::TreeElement) -> Vec<String> {
    let prefix = format!("{}/", parent.path);
    s.elements
        .iter()
        .filter(|element| element.path.starts_with(&prefix))
        .filter_map(|element| element.text.clone())
        .collect()
}

fn element_by_key<'a>(s: &'a TreeSnapshot, key: &str) -> &'a common::TreeElement {
    s.element_by_key(key)
        .unwrap_or_else(|| panic!("tree must contain keyed element {key:?}"))
}

fn card_texts(s: &TreeSnapshot, card_key: &str) -> Vec<String> {
    texts_under(s, element_by_key(s, card_key))
}

fn assert_selected(s: &TreeSnapshot, card_key: &str) {
    let id = card_key.strip_prefix("card-").unwrap_or(card_key);
    assert!(
        !texts(s).iter().any(|text| *text == "no node selected"),
        "selecting {card_key:?} must change the inspector away from the empty state"
    );
    assert!(
        texts(s).iter().any(|text| *text == id),
        "the inspector must show the selected node id {id:?} after tapping {card_key:?}\ntexts: {:?}",
        texts(s).iter().take(40).collect::<Vec<_>>()
    );
}

fn rects_close(a: &Rect, b: &Rect, tolerance: f32) -> bool {
    (a.x - b.x).abs() <= tolerance
        && (a.y - b.y).abs() <= tolerance
        && (a.w - b.w).abs() <= tolerance
        && (a.h - b.h).abs() <= tolerance
}

fn element_scale(tree: &str, key: &str) -> Option<f64> {
    let value: Value = serde_json::from_str(tree).expect("tree JSON");
    value["elements"]
        .as_array()?
        .iter()
        .find(|element| element["key"].as_str() == Some(key))
        .and_then(|element| element["scale"].as_f64())
}

// ---------------------------------------------------------------------------
// Wheel zoom in/out + tap hit testing
// ---------------------------------------------------------------------------

#[test]
fn wheel_zoom_in_and_out_then_tap_selects_the_card_at_screen_position() {
    let scratch = TempDir::new("stage1b-zoom-tap");
    let base_tree = tree_of(&scratch, "base.tree.json", &[]);
    let base = snapshot(&base_tree);
    let base_cards = card_rects(&base);

    let zoom_in =
        script_json(&[json!({"t": 0.1, "type": "wheel", "key": "graph-canvas", "dy": -120})]);
    let zoom_in_tree = script_tree(&scratch, "zoom-in", &zoom_in, &[]);
    let zoom_in_snap = snapshot(&zoom_in_tree);
    let zoom_in_cards = card_rects(&zoom_in_snap);

    let zoom_out = script_json(&[
        json!({"t": 0.1, "type": "wheel", "key": "graph-canvas", "dy": -120}),
        json!({"t": 0.3, "type": "wheel", "key": "graph-canvas", "dy": 60}),
    ]);
    let zoom_out_tree = script_tree(&scratch, "zoom-out", &zoom_out, &[]);
    let zoom_out_snap = snapshot(&zoom_out_tree);
    let _zoom_out_cards = card_rects(&zoom_out_snap);

    let (card_key, card_rect) = first_card_in_canvas(&zoom_out_snap);
    let base_rect = *base_cards
        .get(&card_key)
        .unwrap_or_else(|| panic!("{card_key} must exist in the base tree"));
    let in_rect = *zoom_in_cards
        .get(&card_key)
        .unwrap_or_else(|| panic!("{card_key} must exist after zooming in"));

    assert!(
        in_rect.w > base_rect.w * 1.2,
        "first wheel-in step must zoom the card up: {:?} -> {:?}",
        base_rect,
        in_rect
    );
    assert!(
        card_rect.w < in_rect.w * 0.95,
        "wheel-out step must zoom the card back down: {:?} -> {:?}",
        in_rect,
        card_rect
    );
    assert!(
        card_rect.w > base_rect.w * 1.05,
        "net of in/out wheel steps the camera is still zoomed in: {:?} -> {:?}",
        base_rect,
        card_rect
    );

    let (cx, cy) = center(&card_rect);
    let script = script_json(&[
        json!({"t": 0.1, "type": "wheel", "key": "graph-canvas", "dy": -120}),
        json!({"t": 0.3, "type": "wheel", "key": "graph-canvas", "dy": 60}),
        json!({"t": 0.5, "type": "tap", "x": cx, "y": cy}),
    ]);
    let tapped = snapshot(&script_tree(&scratch, "tapped", &script, &[]));
    assert_selected(&tapped, &card_key);
}

// ---------------------------------------------------------------------------
// Pan then tap / context / hover
// ---------------------------------------------------------------------------

fn pan_script(base: &TreeSnapshot) -> (Vec<Value>, (f32, f32)) {
    let (sx, sy) = empty_canvas_point(base);
    (
        vec![json!({"t": 0.1, "type": "drag", "x": sx, "y": sy, "dx": 60, "dy": 40, "dur": 0.1})],
        (sx, sy),
    )
}

#[test]
fn pan_then_tap_selects_the_card_under_the_pointer() {
    let scratch = TempDir::new("stage1b-pan-tap");
    let base_tree = tree_of(&scratch, "base.tree.json", &[]);
    let base = snapshot(&base_tree);
    let (pan_events, _) = pan_script(&base);
    let pan_probe = snapshot(&script_tree(
        &scratch,
        "pan-probe",
        &script_json(&pan_events),
        &[],
    ));
    let (card_key, card_rect) = first_card_in_canvas(&pan_probe);
    let base_rect = *card_rects(&base)
        .get(&card_key)
        .unwrap_or_else(|| panic!("{card_key} must exist before panning"));
    assert!(
        (card_rect.x - base_rect.x - 60.0).abs() < 2.0
            && (card_rect.y - base_rect.y - 40.0).abs() < 2.0,
        "empty-canvas drag must pan by (60, 40): {card_key} moved {:?} -> {:?}",
        base_rect,
        card_rect
    );

    let (cx, cy) = center(&card_rect);
    let mut events = pan_events;
    events.push(json!({"t": 0.4, "type": "tap", "x": cx, "y": cy}));
    let tapped = snapshot(&script_tree(
        &scratch,
        "panned-tapped",
        &script_json(&events),
        &[],
    ));
    assert_selected(&tapped, &card_key);
}

#[test]
fn pan_then_secondary_click_opens_the_context_menu_for_the_right_card() {
    let scratch = TempDir::new("stage1b-pan-context");
    let base_tree = tree_of(&scratch, "base.tree.json", &[]);
    let base = snapshot(&base_tree);
    let (pan_events, _) = pan_script(&base);
    let pan_probe = snapshot(&script_tree(
        &scratch,
        "pan-probe",
        &script_json(&pan_events),
        &[],
    ));
    let (card_key, card_rect) = first_card_in_canvas(&pan_probe);
    let (cx, cy) = center(&card_rect);

    let mut events = pan_events;
    events.push(json!({"t": 0.4, "type": "secondary-click", "x": cx, "y": cy}));
    let tree = script_tree(&scratch, "panned-context", &script_json(&events), &[]);
    let after = snapshot(&tree);
    let menu = element_by_key(&after, "context-menu").rect;
    assert!(
        (menu.x - (card_rect.right() + 6.0)).abs() < 15.0 && (menu.y - card_rect.y).abs() < 15.0,
        "context menu must anchor to {card_key} at screen position {:?} (card {:?}), got menu {:?}",
        (card_rect.right() + 6.0, card_rect.y),
        card_rect,
        menu
    );
    assert!(
        texts(&after).iter().any(|text| *text == "copy id"),
        "context menu must be the real card menu"
    );
}

#[test]
fn pan_then_hover_shows_the_hover_card_for_the_right_card() {
    let scratch = TempDir::new("stage1b-pan-hover");
    let base_tree = tree_of(&scratch, "base.tree.json", &[]);
    let base = snapshot(&base_tree);
    let (pan_events, _) = pan_script(&base);
    let pan_probe = snapshot(&script_tree(
        &scratch,
        "pan-probe",
        &script_json(&pan_events),
        &[],
    ));
    let (card_key, card_rect) = first_card_with_hover_room(&pan_probe);
    let expected_texts = card_texts(&pan_probe, &card_key);
    let expected_title = expected_texts
        .iter()
        .max_by_key(|text| text.len())
        .expect("card carries text")
        .clone();
    let (cx, cy) = center(&card_rect);

    let mut events = pan_events;
    events.push(json!({"t": 0.4, "type": "move", "x": cx, "y": cy}));
    let after = snapshot(&script_tree(
        &scratch,
        "panned-hover",
        &script_json(&events),
        &[],
    ));
    let hover = element_by_key(&after, "hover-card");
    let hover_texts = texts_under(&after, hover);
    assert!(
        hover_texts.iter().any(|text| text == &expected_title),
        "hover card must describe {card_key} (expected title {expected_title:?}), got {hover_texts:?}"
    );
    assert!(
        (hover.rect.x - (card_rect.right() + 8.0)).abs() < 15.0
            && (hover.rect.y - card_rect.y).abs() < 15.0,
        "hover card must anchor to the panned {card_key} at {:?}, got {:?}",
        (card_rect.right() + 8.0, card_rect.y),
        hover.rect
    );
}

// ---------------------------------------------------------------------------
// Expand chip, card drag and fit after pan/zoom
// ---------------------------------------------------------------------------

#[test]
fn expand_chip_click_after_pan_and_zoom_toggles_expansion() {
    let scratch = TempDir::new("stage1b-expand");
    let base_tree = tree_of(&scratch, "base.tree.json", &[]);
    let base = snapshot(&base_tree);
    let prefix = camera_prefix(&base);
    let camera_tree = script_tree(&scratch, "camera", &script_json(&prefix), &[]);
    let camera = snapshot(&camera_tree);
    let before_cards: BTreeSet<String> = card_rects(&camera).into_keys().collect();
    let canvas = canvas_rect(&camera);

    let chips: Vec<(String, Rect)> = camera
        .elements
        .iter()
        .filter_map(|element| {
            let key = element.key.as_deref()?;
            (key.starts_with("expand-") && canvas.contains(&element.rect, 0.0))
                .then(|| (key.to_string(), element.rect))
        })
        .take(6)
        .collect();
    assert!(
        !chips.is_empty(),
        "an expandable card must keep its expand chip inside the canvas after pan/zoom"
    );

    let mut tried = Vec::new();
    for (chip_key, rect) in chips {
        let (cx, cy) = center(&rect);
        let mut events = prefix.clone();
        events.push(json!({"t": 0.7, "type": "tap", "x": cx, "y": cy}));
        let after = script_tree(
            &scratch,
            &format!(
                "expanded-{}",
                chip_key.replace(|c: char| !c.is_ascii_alphanumeric(), "_")
            ),
            &script_json(&events),
            &[],
        );
        let after_cards: BTreeSet<String> = card_rects(&snapshot(&after)).into_keys().collect();
        if after_cards != before_cards {
            return;
        }
        tried.push(chip_key);
    }
    panic!(
        "tapping expand chips after pan/zoom did not change the visible card set; tried {tried:?}"
    );
}

#[test]
fn card_drag_after_pan_and_zoom_moves_the_card_and_keeps_the_edges_layer() {
    let scratch = TempDir::new("stage1b-card-drag");
    let base_tree = tree_of(&scratch, "base.tree.json", &[]);
    let base = snapshot(&base_tree);
    let prefix = camera_prefix(&base);
    let camera = snapshot(&script_tree(&scratch, "camera", &script_json(&prefix), &[]));
    let (card_key, card_rect) = first_card_in_canvas(&camera);
    let others: Vec<(String, Rect)> = cards_in_canvas(&camera)
        .into_iter()
        .filter(|(key, _)| key != &card_key)
        .collect();
    let (cx, cy) = center(&card_rect);
    let canvas = canvas_rect(&camera);

    let mut events = prefix;
    events.push(json!({
        "t": 0.7,
        "type": "drag",
        "x": cx,
        "y": cy,
        "dx": 40,
        "dy": 30,
        "dur": 0.1
    }));
    let after_tree = script_tree(&scratch, "dragged", &script_json(&events), &[]);
    let after = snapshot(&after_tree);
    let after_card = *card_rects(&after)
        .get(&card_key)
        .unwrap_or_else(|| panic!("{card_key} must still exist after dragging"));

    let delta_x = after_card.x - card_rect.x;
    let delta_y = after_card.y - card_rect.y;
    assert!(
        (delta_x - 40.0).abs() < 8.0 && (delta_y - 30.0).abs() < 8.0,
        "dragging {card_key} by (40, 30) at the zoomed camera must move it by the \
         same screen delta: {:?} -> {:?}",
        card_rect,
        after_card
    );
    assert!(
        (after_card.w - card_rect.w).abs() < 1.0 && (after_card.h - card_rect.h).abs() < 1.0,
        "dragging must move the card, not resize it: {:?} -> {:?}",
        card_rect,
        after_card
    );
    let after_cards = card_rects(&after);
    for (other_key, other_rect) in others {
        if let Some(after_rect) = after_cards.get(&other_key) {
            assert!(
                rects_close(after_rect, &other_rect, 0.1),
                "dragging {card_key} must not move unrelated card {other_key}: {:?} -> {:?}",
                other_rect,
                after_rect
            );
        }
    }
    let edges = after
        .rect_by_key("graph-edges")
        .expect("edges layer must survive the camera transform and drag");
    assert!(
        rects_close(&edges, &canvas, 1.0),
        "edges layer must stay canvas-sized after camera transform + drag: {:?} vs {:?}",
        edges,
        canvas
    );
}

#[test]
fn fit_after_pan_and_zoom_restores_the_baseline_camera() {
    let scratch = TempDir::new("stage1b-fit");
    let base_tree = tree_of(&scratch, "base.tree.json", &[]);
    let base = snapshot(&base_tree);
    let base_cards = card_rects(&base);
    let prefix = camera_prefix(&base);
    let camera = snapshot(&script_tree(&scratch, "camera", &script_json(&prefix), &[]));
    let camera_cards = card_rects(&camera);
    let moved_or_scaled = base_cards.iter().any(|(key, rect)| {
        camera_cards
            .get(key)
            .is_some_and(|camera_rect| !rects_close(rect, camera_rect, 0.5))
    });
    assert!(
        moved_or_scaled,
        "the pan+wheel prefix must actually transform the camera before fit is tested"
    );

    let mut events = prefix;
    events.push(json!({"t": 0.7, "type": "key", "name": "f"}));
    let fitted = snapshot(&script_tree(&scratch, "fitted", &script_json(&events), &[]));
    let fitted_cards = card_rects(&fitted);
    assert_eq!(
        fitted_cards.keys().collect::<Vec<_>>(),
        base_cards.keys().collect::<Vec<_>>(),
        "f must keep the same cards as the fitted baseline"
    );
    for (key, base_rect) in &base_cards {
        let fitted_rect = &fitted_cards[key];
        assert!(
            rects_close(base_rect, fitted_rect, 0.05),
            "f must restore the fitted camera for {key}: base {:?}, after fit {:?}",
            base_rect,
            fitted_rect
        );
    }
}

// ---------------------------------------------------------------------------
// Screen-space overlays
// ---------------------------------------------------------------------------

#[test]
fn hover_overlay_stays_unscaled_and_anchored_after_wheel_zoom() {
    let scratch = TempDir::new("stage1b-hover-overlay");
    let base_tree = tree_of(&scratch, "base.tree.json", &[]);
    let base = snapshot(&base_tree);
    let base_cards = card_rects(&base);

    let prefix = camera_prefix(&base);
    let prefix_script = script_json(&prefix);
    let camera_tree = script_tree(&scratch, "camera", &prefix_script, &[]);
    let camera = snapshot(&camera_tree);
    let (card_key, camera_card) = first_card_with_hover_room(&camera);
    let base_card = *base_cards
        .get(&card_key)
        .unwrap_or_else(|| panic!("{card_key} must exist before zooming"));
    assert!(
        camera_card.w > base_card.w * 1.1,
        "camera prefix must zoom the card in before testing the overlay: {:?} -> {:?}",
        base_card,
        camera_card
    );

    let base_center = center(&base_card);
    let base_hover_script = script_json(&[json!({
        "t": 0.3,
        "type": "move",
        "x": base_center.0,
        "y": base_center.1
    })]);
    let base_hover = snapshot(&script_tree(
        &scratch,
        "base-hover",
        &base_hover_script,
        &[],
    ));
    let base_hover_rect = element_by_key(&base_hover, "hover-card").rect;

    let camera_center = center(&camera_card);
    let mut zoomed_events = prefix;
    zoomed_events
        .push(json!({"t": 0.7, "type": "move", "x": camera_center.0, "y": camera_center.1}));
    let zoomed_tree = script_tree(&scratch, "zoomed-hover", &script_json(&zoomed_events), &[]);
    let zoomed = snapshot(&zoomed_tree);
    let hover = element_by_key(&zoomed, "hover-card");
    let hover_texts = texts_under(&zoomed, hover);
    let expected_title = card_texts(&camera, &card_key)
        .into_iter()
        .max_by_key(|text| text.len())
        .expect("card carries a title");
    assert!(
        hover_texts.iter().any(|text| text == &expected_title),
        "zoomed hover card must still describe {card_key} ({expected_title:?}), got {hover_texts:?}"
    );
    assert!(
        (hover.rect.w - base_hover_rect.w).abs() < 1.0
            && (hover.rect.h - base_hover_rect.h).abs() < 1.0,
        "hover overlay must keep its unscaled screen size under wheel zoom: \
         baseline {:?}, zoomed {:?}",
        base_hover_rect,
        hover.rect
    );
    if let Some(scale) = element_scale(&zoomed_tree, "hover-card") {
        assert!(
            (scale - 1.0).abs() < 0.05,
            "hover overlay must not inherit the camera's live scale: scale={scale}"
        );
    }
    assert!(
        (hover.rect.x - (camera_card.right() + 8.0)).abs() < 15.0
            && (hover.rect.y - camera_card.y).abs() < 15.0,
        "hover overlay must anchor to the zoomed screen rect of {card_key}: \
         expected near {:?}, got {:?}",
        (camera_card.right() + 8.0, camera_card.y),
        hover.rect
    );
}

#[test]
fn diff_legend_stays_pinned_and_unscaled_after_wheel_zoom() {
    let scratch = TempDir::new("stage1b-legend");
    let base_tree = tree_of(&scratch, "base-compare.tree.json", &["--scene", "compare"]);
    let base = snapshot(&base_tree);
    let base_legend = *base
        .rect_by_key("diff-legend")
        .as_ref()
        .expect("compare scene must show the diff legend");
    let base_cards = card_rects(&base);
    let card_key = base_cards
        .keys()
        .next()
        .expect("compare scene renders cards")
        .clone();
    let base_card = base_cards[&card_key];

    let zoom =
        script_json(&[json!({"t": 0.2, "type": "wheel", "key": "graph-canvas", "dy": -120})]);
    let zoomed_tree = script_tree(&scratch, "compare-zoom", &zoom, &["--scene", "compare"]);
    let zoomed = snapshot(&zoomed_tree);
    let zoomed_legend = *zoomed
        .rect_by_key("diff-legend")
        .as_ref()
        .expect("zoomed compare scene must keep the diff legend");
    let zoomed_card = card_rects(&zoomed)[&card_key];

    assert!(
        zoomed_card.w > base_card.w * 1.2,
        "wheel step must zoom the cards under the diff overlay: {:?} -> {:?}",
        base_card,
        zoomed_card
    );
    assert!(
        rects_close(&base_legend, &zoomed_legend, 0.05),
        "diff legend must stay pinned and unscaled in screen space under zoom: \
         baseline {:?}, zoomed {:?}",
        base_legend,
        zoomed_legend
    );
}
