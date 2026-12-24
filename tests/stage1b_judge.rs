//! Stage 1B judge edge-case tests.
//!
//! Adds the missing coverage around the live camera and memoized cards:
//! exact anchor/pan projection, marquee after camera movement, Enter centring,
//! pane resize, layout rebuild hit-testing, hover timing, and stale hover after
//! a horizontal wheel pan. The last two encode the hover-suppression contract
//! the current implementation violates; the rest guard existing behaviour.

mod common;
mod stage1b_support;

use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

use common::{write_script, Rect, TempDir, TreeSnapshot};
use serde_json::{json, Value};

const STORE: &str = "/deccy-new";
const VIEWPORT: &str = "1440x900";
const TIMEOUT: Duration = Duration::from_secs(60);

fn tree_at(scratch: &TempDir, name: &str, size: &str, extra: &[&str]) -> String {
    let path = scratch.file(name);
    stage1b_support::gui_tree_bounded(&path, Path::new(STORE), size, extra, TIMEOUT)
}

fn script_tree_at(
    scratch: &TempDir,
    name: &str,
    size: &str,
    script: &str,
    extra: &[&str],
) -> String {
    let script_path = write_script(scratch, &format!("{name}.script.json"), script);
    let mut args = vec!["--script", script_path.to_str().expect("utf-8 script path")];
    args.extend_from_slice(extra);
    tree_at(scratch, &format!("{name}.tree.json"), size, &args)
}

fn tree_of(scratch: &TempDir, name: &str, extra: &[&str]) -> String {
    tree_at(scratch, &format!("{name}.tree.json"), VIEWPORT, extra)
}

fn script_tree(scratch: &TempDir, name: &str, script: &str, extra: &[&str]) -> String {
    script_tree_at(scratch, name, VIEWPORT, script, extra)
}

fn snapshot(tree: &str) -> TreeSnapshot {
    TreeSnapshot::parse(tree)
}

fn script_json(events: &[Value]) -> String {
    // Stage 2: the history overlay starts open over the left of the canvas on
    // the git-backed fixture; close it first (without changing canvas/cards)
    // so pointer events target the graph.
    let mut all = vec![json!({"t": 0.01, "type": "key", "name": "h"})];
    all.extend_from_slice(events);
    Value::Array(all).to_string()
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

fn center(rect: &Rect) -> (f32, f32) {
    (rect.x + rect.w * 0.5, rect.y + rect.h * 0.5)
}

fn point_in_rect(point: (f32, f32), rect: &Rect) -> bool {
    point.0 >= rect.x && point.0 <= rect.right() && point.1 >= rect.y && point.1 <= rect.bottom()
}

fn rects_overlap(a: &Rect, b: &Rect) -> bool {
    a.x < b.right() && a.right() > b.x && a.y < b.bottom() && a.bottom() > b.y
}

fn empty_canvas_point(s: &TreeSnapshot) -> (f32, f32) {
    let canvas = canvas_rect(s);
    let obstacles: Vec<Rect> = card_rects(s).into_values().collect();
    for gy in 0..70 {
        for gx in 0..90 {
            let point = (
                canvas.x + 6.0 + gx as f32 * 8.0,
                canvas.y + 6.0 + gy as f32 * 8.0,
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

fn texts(s: &TreeSnapshot) -> Vec<&str> {
    s.elements
        .iter()
        .filter_map(|element| element.text.as_deref())
        .collect()
}

fn texts_under(s: &TreeSnapshot, key: &str) -> Vec<String> {
    let Some(element) = s.element_by_key(key) else {
        return Vec::new();
    };
    let prefix = format!("{}/", element.path);
    s.elements
        .iter()
        .filter(|element| element.path.starts_with(&prefix))
        .filter_map(|element| element.text.clone())
        .collect()
}

fn card_title(s: &TreeSnapshot, card_key: &str) -> String {
    texts_under(s, card_key)
        .into_iter()
        .max_by_key(|text| text.len())
        .unwrap_or_else(|| panic!("{card_key} must carry text"))
}

fn assert_selected(s: &TreeSnapshot, card_key: &str) {
    let id = card_key.strip_prefix("card-").unwrap_or(card_key);
    assert!(
        !texts(s).iter().any(|text| *text == "no node selected"),
        "selecting {card_key:?} must change the inspector away from the empty state"
    );
    assert!(
        texts(s).iter().any(|text| *text == id),
        "the inspector must show the selected node id {id:?} after selecting {card_key:?}"
    );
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

fn text_rect(s: &TreeSnapshot, label: &str) -> Rect {
    s.elements
        .iter()
        .find(|element| element.text.as_deref() == Some(label))
        .map(|element| element.rect)
        .unwrap_or_else(|| panic!("tree must show text {label:?}"))
}

fn rects_close(a: &Rect, b: &Rect, tolerance: f32) -> bool {
    (a.x - b.x).abs() <= tolerance
        && (a.y - b.y).abs() <= tolerance
        && (a.w - b.w).abs() <= tolerance
        && (a.h - b.h).abs() <= tolerance
}

// ---------------------------------------------------------------------------
// Live camera projection, marquee, centre, resize and layout rebuild
// ---------------------------------------------------------------------------

#[test]
fn wheel_anchor_and_pan_projection_are_exact_on_the_first_gesture() {
    let scratch = TempDir::new("stage1b-judge-projection");
    let base_tree = tree_of(&scratch, "base", &[]);
    let base = snapshot(&base_tree);
    let (card_key, base_rect) = first_card_in_canvas(&base);
    let (cx, cy) = center(&base_rect);

    let anchor_script = script_json(&[json!({
        "t": 0.2,
        "type": "wheel",
        "x": cx,
        "y": cy,
        "dy": -120
    })]);
    let anchored = snapshot(&script_tree(&scratch, "anchored", &anchor_script, &[]));
    let zoomed_rect = card_rects(&anchored)[&card_key];
    let zoom = zoomed_rect.w / base_rect.w;
    assert!(
        zoom > 1.2,
        "one wheel-in step must zoom {card_key} up: {base_rect:?} -> {zoomed_rect:?}"
    );
    let expected_x = cx + (base_rect.x - cx) * zoom;
    let expected_y = cy + (base_rect.y - cy) * zoom;
    assert!(
        (zoomed_rect.x - expected_x).abs() < 0.15 && (zoomed_rect.y - expected_y).abs() < 0.15,
        "wheel zoom at ({cx}, {cy}) must keep that world point fixed: expected \
         top-left ({expected_x}, {expected_y}), got {:?}",
        zoomed_rect
    );
    assert!(
        (zoomed_rect.w / base_rect.w - zoomed_rect.h / base_rect.h).abs() < 0.01,
        "uniform zoom must scale both card axes equally: {base_rect:?} -> {zoomed_rect:?}"
    );

    let pan_script = script_json(&[json!({
        "t": 0.2,
        "type": "wheel",
        "x": cx,
        "y": cy,
        "dx": 40,
        "dy": 0,
        "shift": true
    })]);
    let panned = snapshot(&script_tree(&scratch, "panned", &pan_script, &[]));
    let pan_rect = card_rects(&panned)[&card_key];
    assert!(
        (pan_rect.x - base_rect.x - 40.0).abs() < 0.1
            && (pan_rect.y - base_rect.y).abs() < 0.1
            && (pan_rect.w - base_rect.w).abs() < 0.1,
        "a horizontal shift-wheel pan by dx=40 must translate cards by (40, 0) \
         without scaling: {base_rect:?} -> {pan_rect:?}"
    );

    let shift_vertical = script_json(&[json!({
        "t": 0.2,
        "type": "wheel",
        "x": cx,
        "y": cy,
        "dy": 20,
        "shift": true
    })]);
    let shifted = snapshot(&script_tree(
        &scratch,
        "shift-vertical",
        &shift_vertical,
        &[],
    ));
    let shifted_rect = card_rects(&shifted)[&card_key];
    assert!(
        (shifted_rect.x - base_rect.x).abs() < 0.1
            && (shifted_rect.y - (base_rect.y - 20.0)).abs() < 0.1
            && (shifted_rect.w - base_rect.w).abs() < 0.1,
        "shift+vertical wheel must pan vertically (content up for positive dy): \
         {base_rect:?} -> {shifted_rect:?}"
    );
}

#[test]
fn marquee_selects_only_the_target_card_after_pan_and_zoom() {
    let scratch = TempDir::new("stage1b-judge-marquee");
    let base = snapshot(&tree_of(&scratch, "base", &[]));
    let (sx, sy) = empty_canvas_point(&base);
    let prefix = vec![
        json!({"t": 0.1, "type": "drag", "x": sx, "y": sy, "dx": 50, "dy": 30, "dur": 0.1}),
        json!({"t": 0.4, "type": "wheel", "key": "graph-canvas", "dy": -120}),
    ];
    let prefix_json = script_json(&prefix);
    let camera = snapshot(&script_tree(&scratch, "camera", &prefix_json, &[]));
    let canvas = canvas_rect(&camera);
    let all = card_rects(&camera);

    let mut chosen = None;
    for (card_key, rect) in cards_in_canvas(&camera) {
        let box_rect = Rect {
            x: rect.x - 1.0,
            y: rect.y - 1.0,
            w: rect.w + 2.0,
            h: rect.h + 2.0,
        };
        if !canvas.contains(&box_rect, 0.0) {
            continue;
        }
        if all
            .iter()
            .any(|(other, other_rect)| other != &card_key && rects_overlap(other_rect, &box_rect))
        {
            continue;
        }
        if all
            .values()
            .any(|other_rect| point_in_rect((box_rect.x, box_rect.y), other_rect))
        {
            continue;
        }
        chosen = Some((card_key, box_rect));
        break;
    }
    let (card_key, box_rect) =
        chosen.expect("camera layout must have an isolated card inside the canvas");

    let mut events = prefix;
    events.push(json!({"t": 0.6, "hold": "cmd"}));
    events.push(json!({
        "t": 0.7,
        "type": "drag",
        "x": box_rect.x,
        "y": box_rect.y,
        "dx": box_rect.w,
        "dy": box_rect.h,
        "dur": 0.1
    }));
    events.push(json!({"t": 0.95, "hold": ""}));
    let after = snapshot(&script_tree(
        &scratch,
        "marquee",
        &script_json(&events),
        &[],
    ));
    assert_selected(&after, &card_key);
}

#[test]
fn enter_centres_the_selected_card_at_the_current_zoom() {
    let scratch = TempDir::new("stage1b-judge-enter");
    let base = snapshot(&tree_of(&scratch, "base", &[]));
    let canvas = canvas_rect(&base);
    let (card_key, card_rect) = first_card_in_canvas(&base);
    let (cx, cy) = center(&card_rect);
    let events = vec![
        json!({"t": 0.1, "type": "tap", "x": cx, "y": cy}),
        json!({
            "t": 0.3,
            "type": "wheel",
            "x": canvas.x + 100.0,
            "y": canvas.y + 100.0,
            "dy": -240
        }),
    ];
    let before = snapshot(&script_tree(&scratch, "zoomed", &script_json(&events), &[]));
    let before_rect = card_rects(&before)[&card_key];

    let mut with_enter = events;
    with_enter.push(json!({"t": 0.6, "type": "key", "name": "Enter"}));
    let after = snapshot(&script_tree(
        &scratch,
        "centred",
        &script_json(&with_enter),
        &[],
    ));
    let after_rect = card_rects(&after)[&card_key];
    let canvas_after = canvas_rect(&after);
    let (card_cx, card_cy) = center(&after_rect);
    let (pane_cx, pane_cy) = center(&canvas_after);
    assert!(
        (card_cx - pane_cx).abs() < 1.0 && (card_cy - pane_cy).abs() < 1.0,
        "Enter must centre {card_key} in the pane: card centre ({card_cx}, {card_cy}) \
         vs pane centre ({pane_cx}, {pane_cy})"
    );
    assert!(
        (after_rect.w - before_rect.w).abs() < 0.1 && (after_rect.h - before_rect.h).abs() < 0.1,
        "Enter must keep the current zoom: {:?} -> {:?}",
        before_rect,
        after_rect
    );
}

#[test]
fn pane_resize_keeps_fitted_and_manual_cameras_consistent() {
    let scratch = TempDir::new("stage1b-judge-resize");
    let resize_script = script_json(&[json!({
        "t": 0.1,
        "type": "resize",
        "dw": 60,
        "dh": 40,
        "dur": 0.05
    })]);

    // Fit mode: resizing refits, matching a fresh window at the new size.
    let resized_fit = snapshot(&script_tree_at(
        &scratch,
        "resized-fit",
        "1440x900",
        &resize_script,
        &[],
    ));
    let fresh = snapshot(&tree_at(&scratch, "fresh-1500", "1500x940", &[]));
    let fit_cards = card_rects(&resized_fit);
    let fresh_cards = card_rects(&fresh);
    assert_eq!(
        fit_cards.keys().collect::<Vec<_>>(),
        fresh_cards.keys().collect::<Vec<_>>(),
        "resizing in fit mode must keep the same card set as a fresh window"
    );
    for (card_key, rect) in &fit_cards {
        assert!(
            rects_close(rect, &fresh_cards[card_key], 0.5),
            "fit-mode resize must refit {card_key} like a fresh viewport: {:?} vs {:?}",
            rect,
            fresh_cards[card_key]
        );
    }

    // Manual camera: resizing keeps the pinned pan/zoom.
    let zoom_event = json!({
        "t": 0.1,
        "type": "wheel",
        "x": 405.0,
        "y": 176.0,
        "dy": -120
    });
    let before = snapshot(&script_tree(
        &scratch,
        "manual-before",
        &script_json(&[zoom_event.clone()]),
        &[],
    ));
    let after = snapshot(&script_tree(
        &scratch,
        "manual-after",
        &script_json(&[
            zoom_event,
            json!({"t": 0.4, "type": "resize", "dw": 60, "dh": 40, "dur": 0.05}),
        ]),
        &[],
    ));
    let before_cards = card_rects(&before);
    let after_cards = card_rects(&after);
    assert_eq!(
        before_cards.len(),
        after_cards.len(),
        "manual-camera resize must keep the card set"
    );
    for (card_key, rect) in &before_cards {
        assert!(
            rects_close(rect, &after_cards[card_key], 0.5),
            "manual-camera resize must keep {card_key} in place: {:?} -> {:?}",
            rect,
            after_cards[card_key]
        );
    }
}

#[test]
fn group_by_type_layout_rebuild_keeps_live_camera_and_hit_testing() {
    let scratch = TempDir::new("stage1b-judge-layout");
    let base = snapshot(&tree_of(&scratch, "base", &[]));
    let canvas = canvas_rect(&base);
    let zoom_event = json!({
        "t": 0.1,
        "type": "wheel",
        "x": canvas.x + 100.0,
        "y": canvas.y + 100.0,
        "dy": -120
    });
    let zoomed = snapshot(&script_tree(
        &scratch,
        "zoomed",
        &script_json(&[zoom_event.clone()]),
        &[],
    ));

    // Stage 2: group by type lives only in the settings modal.
    let probe = snapshot(&script_tree(
        &scratch,
        "settings-open",
        &script_json(&[
            zoom_event.clone(),
            json!({"t": 0.3, "type": "tap", "key": "settings-button"}),
        ]),
        &[],
    ));
    assert!(
        probe.element_by_key("settings-dialog").is_some(),
        "settings-button must open the settings modal"
    );
    let (gx, gy) = center(&text_rect(&probe, "group by type"));
    let toggle_events = vec![
        zoom_event,
        json!({"t": 0.3, "type": "tap", "key": "settings-button"}),
        json!({"t": 0.45, "type": "tap", "x": gx, "y": gy}),
        json!({"t": 0.6, "type": "key", "name": "Escape"}),
    ];
    let toggled = snapshot(&script_tree(
        &scratch,
        "toggled",
        &script_json(&toggle_events),
        &[],
    ));
    let toggled_cards = card_rects(&toggled);
    assert_eq!(
        toggled_cards.len(),
        card_rects(&zoomed).len(),
        "grouping by type must keep every card"
    );
    assert!(
        toggled_cards
            .iter()
            .any(|(key, rect)| !rects_close(rect, &card_rects(&zoomed)[key], 0.5)),
        "group by type must actually rebuild the layout"
    );

    let zoom_key = card_rects(&zoomed)
        .keys()
        .next()
        .expect("zoomed tree has a card")
        .clone();
    let before_width = card_rects(&zoomed)[&zoom_key].w;
    let after_width = toggled_cards[&zoom_key].w;
    assert!(
        (after_width / before_width - 1.0).abs() < 0.01,
        "layout rebuild must keep the pinned camera zoom: {zoom_key} width {before_width} -> {after_width}"
    );

    // Tap the rebuilt card where it is drawn now; hit testing must follow the
    // live transform and updated layout together.
    let (target_key, target_rect) = first_card_in_canvas(&toggled);
    let (tx, ty) = center(&target_rect);
    let mut events = toggle_events;
    events.push(json!({"t": 0.8, "type": "tap", "x": tx, "y": ty}));
    let tapped = snapshot(&script_tree(
        &scratch,
        "toggled-tapped",
        &script_json(&events),
        &[],
    ));
    assert_selected(&tapped, &target_key);
}

// ---------------------------------------------------------------------------
// Hover timing / stale hover
// ---------------------------------------------------------------------------

#[test]
fn hover_card_appears_when_the_pointer_moves_to_a_card_right_after_a_wheel_step() {
    let scratch = TempDir::new("stage1b-judge-hover-enter");
    let base = snapshot(&tree_of(&scratch, "base", &[]));
    let (sx, sy) = empty_canvas_point(&base);
    let prefix = vec![
        json!({"t": 0.1, "type": "drag", "x": sx, "y": sy, "dx": 50, "dy": 30, "dur": 0.1}),
        json!({"t": 0.4, "type": "wheel", "key": "graph-canvas", "dy": -120}),
    ];
    let camera = snapshot(&script_tree(&scratch, "camera", &script_json(&prefix), &[]));
    let (card_key, card_rect) = first_card_with_hover_room(&camera);
    let expected_title = card_title(&camera, &card_key);
    let (cx, cy) = center(&card_rect);

    let mut events = prefix;
    // 50 ms after the wheel: within the implementation's 80 ms hover
    // suppression window, yet unambiguously a real pointer move onto the card.
    events.push(json!({"t": 0.45, "type": "move", "x": cx, "y": cy}));
    let after = snapshot(&script_tree(
        &scratch,
        "hovered",
        &script_json(&events),
        &[],
    ));
    let Some(hover) = after.element_by_key("hover-card") else {
        panic!(
            "a pointer move onto {card_key} 50 ms after a wheel step must show \
             the hover card; hover-card was not rendered"
        );
    };
    let hover_texts = texts_under(&after, "hover-card");
    assert!(
        hover_texts.iter().any(|text| text == &expected_title),
        "hover card must describe {card_key} ({expected_title:?}), got {hover_texts:?}"
    );
    assert!(
        (hover.rect.x - (card_rect.right() + 8.0)).abs() < 15.0
            && (hover.rect.y - card_rect.y).abs() < 15.0,
        "hover card must stay anchored to {card_key}: expected near {:?}, got {:?}",
        (card_rect.right() + 8.0, card_rect.y),
        hover.rect
    );
}

#[test]
fn horizontal_wheel_pan_clears_a_stale_hover_card() {
    let scratch = TempDir::new("stage1b-judge-hover-stale");
    let base = snapshot(&tree_of(&scratch, "base", &[]));
    let base_cards = card_rects(&base);
    let canvas = canvas_rect(&base);

    // Pick an on-canvas card whose centre will be empty canvas after the whole
    // graph pans right by 90 points.
    let mut chosen = None;
    for (card_key, rect) in cards_in_canvas(&base) {
        let (cx, cy) = center(&rect);
        let covered_after_pan = base_cards.values().any(|other| {
            let shifted = Rect {
                x: other.x + 90.0,
                ..*other
            };
            point_in_rect((cx, cy), &shifted)
        });
        if !covered_after_pan {
            chosen = Some((card_key, rect));
            break;
        }
    }
    let (card_key, card_rect) =
        chosen.expect("fixture must have a card over empty space after pan");
    let (cx, cy) = center(&card_rect);
    let expected_title = card_title(&base, &card_key);

    let hover_only = script_json(&[json!({"t": 0.1, "type": "move", "x": cx, "y": cy})]);
    let hovered = snapshot(&script_tree(&scratch, "hovered", &hover_only, &[]));
    let hover_texts = texts_under(&hovered, "hover-card");
    assert!(
        hover_texts.iter().any(|text| text == &expected_title),
        "baseline hover over {card_key} ({expected_title:?}) must render, got {hover_texts:?}"
    );

    let empty = (canvas.x + 8.0, canvas.y + 8.0);
    let events = script_json(&[
        json!({"t": 0.1, "type": "move", "x": cx, "y": cy}),
        json!({
            "t": 0.2,
            "type": "wheel",
            "x": cx,
            "y": cy,
            "dx": 90,
            "dy": 0,
            "shift": true
        }),
        // Well after the 80 ms window: a real move to empty canvas.
        json!({"t": 0.6, "type": "move", "x": empty.0, "y": empty.1}),
    ]);
    let after = snapshot(&script_tree(&scratch, "panned", &events, &[]));
    let after_rect = card_rects(&after)[&card_key];
    assert!(
        (after_rect.x - card_rect.x - 90.0).abs() < 1.5,
        "the horizontal pan must move {card_key} right by 90: {:?} -> {:?}",
        card_rect,
        after_rect
    );
    assert!(
        !card_rects(&after)
            .values()
            .any(|rect| point_in_rect(empty, rect)),
        "test setup: the final pointer point {empty:?} must be empty canvas"
    );
    assert!(
        after.element_by_key("hover-card").is_none(),
        "hover-card for {card_key} must be cleared once its card panned out from \
         under the pointer and the pointer moved to empty canvas; it is still \
         showing a stale hover overlay"
    );
}

// ---------------------------------------------------------------------------
// Stage 1B judge pass 2: hover edge cases across camera, drags, expand,
// search and filters.
// ---------------------------------------------------------------------------

fn assert_hover_shows(s: &TreeSnapshot, card_key: &str) {
    let hover = s
        .element_by_key("hover-card")
        .unwrap_or_else(|| panic!("expected a hover-card for {card_key}, none rendered"));
    let hover_texts = texts_under(s, "hover-card");
    let title = card_title(s, card_key);
    assert!(
        hover_texts.iter().any(|text| text == &title),
        "hover-card must describe {card_key} ({title:?}), got {hover_texts:?}"
    );
    let card = *card_rects(s)
        .get(card_key)
        .unwrap_or_else(|| panic!("{card_key} must be rendered"));
    assert!(
        (hover.rect.x - (card.right() + 8.0)).abs() < 15.0 && (hover.rect.y - card.y).abs() < 15.0,
        "hover-card must stay anchored to {card_key}: expected near {:?}, got {:?} (card {:?})",
        (card.right() + 8.0, card.y),
        hover.rect,
        card
    );
}

fn assert_hover_under_point(s: &TreeSnapshot, point: (f32, f32)) {
    let expected = card_rects(s)
        .into_iter()
        .find(|(_, rect)| rect.w >= 4.0 && rect.h >= 4.0 && point_in_rect(point, rect));
    match expected {
        Some((card_key, _)) => assert_hover_shows(s, &card_key),
        None => assert!(
            s.element_by_key("hover-card").is_none(),
            "hover-card must clear when camera/pan leaves no card under {point:?}; \
             got {:?}",
            texts_under(s, "hover-card")
        ),
    }
}

#[test]
fn hover_tracks_wheel_zoom_and_clears_when_camera_moves_the_card_away() {
    let scratch = TempDir::new("stage1b-judge-hover-camera");
    let base = snapshot(&tree_of(&scratch, "base", &[]));
    let (card_key, card_rect) = first_card_with_hover_room(&base);
    let (cx, cy) = center(&card_rect);
    let canvas = canvas_rect(&base);

    let hover_only = script_json(&[json!({"t": 0.1, "type": "move", "x": cx, "y": cy})]);
    let hovered = snapshot(&script_tree(&scratch, "hovered", &hover_only, &[]));
    assert_hover_shows(&hovered, &card_key);

    // Zoom anchored on the card: the pointer stays over it and the overlay
    // follows the zoomed card.
    let zoom_on_card = script_json(&[
        json!({"t": 0.1, "type": "move", "x": cx, "y": cy}),
        json!({"t": 0.3, "type": "wheel", "x": cx, "y": cy, "dy": -120}),
    ]);
    let zoomed = snapshot(&script_tree(&scratch, "zoom-on-card", &zoom_on_card, &[]));
    assert_hover_shows(&zoomed, &card_key);
    assert!(
        card_rects(&zoomed)[&card_key].w > card_rect.w * 1.2,
        "wheel zoom at the pointer must enlarge {card_key}"
    );

    // Zoom anchored away from the card: the live camera moves the card out
    // from under the stationary pointer, so hover must not stay stale.
    let zoom_away = script_json(&[
        json!({"t": 0.1, "type": "move", "x": cx, "y": cy}),
        json!({
            "t": 0.3,
            "type": "wheel",
            "x": canvas.x + 6.0,
            "y": canvas.y + 6.0,
            "dy": -120
        }),
    ]);
    let zoomed_away = snapshot(&script_tree(&scratch, "zoom-away", &zoom_away, &[]));
    assert_hover_under_point(&zoomed_away, (cx, cy));

    // Shift+vertical pan moves the card up away from the pointer.
    let shift_vertical = script_json(&[
        json!({"t": 0.1, "type": "move", "x": cx, "y": cy}),
        json!({
            "t": 0.3,
            "type": "wheel",
            "x": cx,
            "y": cy,
            "dy": 120,
            "shift": true
        }),
    ]);
    let shifted_v = snapshot(&script_tree(
        &scratch,
        "shift-vertical",
        &shift_vertical,
        &[],
    ));
    assert_hover_under_point(&shifted_v, (cx, cy));

    // Shift+horizontal pan moves the card right away from the pointer.
    let shift_horizontal = script_json(&[
        json!({"t": 0.1, "type": "move", "x": cx, "y": cy}),
        json!({
            "t": 0.3,
            "type": "wheel",
            "x": cx,
            "y": cy,
            "dx": 140,
            "dy": 0,
            "shift": true
        }),
    ]);
    let shifted_h = snapshot(&script_tree(
        &scratch,
        "shift-horizontal",
        &shift_horizontal,
        &[],
    ));
    assert_hover_under_point(&shifted_h, (cx, cy));

    // Plain horizontal wheel pan likewise clears the stale overlay.
    let horizontal = script_json(&[
        json!({"t": 0.1, "type": "move", "x": cx, "y": cy}),
        json!({
            "t": 0.3,
            "type": "wheel",
            "x": cx,
            "y": cy,
            "dx": 140,
            "dy": 0
        }),
    ]);
    let panned_h = snapshot(&script_tree(&scratch, "horizontal", &horizontal, &[]));
    assert_hover_under_point(&panned_h, (cx, cy));
}

#[test]
fn hover_overlay_stays_unscaled_and_anchored_to_zoomed_and_panned_card() {
    let scratch = TempDir::new("stage1b-judge-hover-zoom-pan");
    let base = snapshot(&tree_of(&scratch, "base", &[]));
    let (card_key, card_rect) = first_card_with_hover_room(&base);
    let (cx, cy) = center(&card_rect);

    let baseline_script = script_json(&[json!({"t": 0.1, "type": "move", "x": cx, "y": cy})]);
    let baseline = snapshot(&script_tree(&scratch, "baseline", &baseline_script, &[]));
    let baseline_hover = baseline
        .element_by_key("hover-card")
        .expect("baseline hover card")
        .rect;

    // Probe the zoom+pan camera without hover so we know where the card lands.
    let camera_script = script_json(&[
        json!({"t": 0.2, "type": "wheel", "x": cx, "y": cy, "dy": -120}),
        json!({
            "t": 0.4,
            "type": "wheel",
            "x": cx,
            "y": cy,
            "dx": 40,
            "dy": 0,
            "shift": true
        }),
    ]);
    let camera = snapshot(&script_tree(&scratch, "camera", &camera_script, &[]));
    let camera_card = card_rects(&camera)[&card_key];
    assert!(
        camera_card.w > card_rect.w * 1.2,
        "camera prefix must zoom {card_key}: {:?} -> {:?}",
        card_rect,
        camera_card
    );
    let (new_cx, new_cy) = center(&camera_card);
    assert!(
        (new_cx - (cx + 40.0)).abs() < 1.5 && (new_cy - cy).abs() < 1.5,
        "shift-horizontal dx=40 must pan the zoomed card right by 40: \
         expected centre ({}, {}), got ({new_cx}, {new_cy})",
        cx + 40.0,
        cy
    );

    let combined_script = script_json(&[
        json!({"t": 0.1, "type": "move", "x": cx, "y": cy}),
        json!({"t": 0.3, "type": "wheel", "x": cx, "y": cy, "dy": -120}),
        json!({
            "t": 0.5,
            "type": "wheel",
            "x": cx,
            "y": cy,
            "dx": 40,
            "dy": 0,
            "shift": true
        }),
        json!({"t": 0.7, "type": "move", "x": new_cx, "y": new_cy}),
    ]);
    let combined = snapshot(&script_tree(&scratch, "combined", &combined_script, &[]));
    let final_card = card_rects(&combined)[&card_key];
    assert!(
        rects_close(&final_card, &camera_card, 1.0),
        "hover movement must not disturb the zoomed/panned camera: {:?} vs {:?}",
        final_card,
        camera_card
    );
    assert_hover_shows(&combined, &card_key);
    let hover = combined
        .element_by_key("hover-card")
        .expect("hover card after zoom+pan")
        .rect;
    assert!(
        (hover.w - baseline_hover.w).abs() < 1.0 && (hover.h - baseline_hover.h).abs() < 1.0,
        "hover overlay must keep its unscaled screen size after zoom+pan: \
         baseline {:?}, final {:?}",
        baseline_hover,
        hover
    );
    assert!(
        (hover.x - (final_card.right() + 8.0)).abs() < 15.0
            && (hover.y - final_card.y).abs() < 15.0,
        "hover overlay must anchor to the zoomed/panned card rect {:?}, got {:?}",
        final_card,
        hover
    );
}

#[test]
fn hover_clears_and_reenters_across_drag_pan_and_card_drag() {
    let scratch = TempDir::new("stage1b-judge-hover-drags");
    let base = snapshot(&tree_of(&scratch, "base", &[]));
    let (card_key, card_rect) = first_card_with_hover_room(&base);
    let (cx, cy) = center(&card_rect);
    let (sx, sy) = empty_canvas_point(&base);

    // Direct move from one card to another updates the hover identity.
    let (other_key, other_rect) = cards_in_canvas(&base)
        .into_iter()
        .find(|(key, rect)| key != &card_key && rect.right() + 360.0 < canvas_rect(&base).right())
        .expect("fixture needs a second card with hover room");
    let (ox, oy) = center(&other_rect);
    let switch_script = script_json(&[
        json!({"t": 0.1, "type": "move", "x": cx, "y": cy}),
        json!({"t": 0.3, "type": "move", "x": ox, "y": oy}),
    ]);
    let switched = snapshot(&script_tree(&scratch, "switch", &switch_script, &[]));
    assert_hover_shows(&switched, &other_key);

    // Hover a card, then drag-pan the canvas: the pointer jumps to empty
    // canvas and the card moves away, so no stale hover may survive.
    let pan_dx = 60.0;
    let pan_dy = 40.0;
    let hover_then_pan = script_json(&[
        json!({"t": 0.1, "type": "move", "x": cx, "y": cy}),
        json!({
            "t": 0.3,
            "type": "drag",
            "x": sx,
            "y": sy,
            "dx": pan_dx,
            "dy": pan_dy,
            "dur": 0.1
        }),
    ]);
    let panned_tree = script_tree(&scratch, "hover-then-pan", &hover_then_pan, &[]);
    let panned = snapshot(&panned_tree);
    let panned_card = card_rects(&panned)[&card_key];
    assert!(
        (panned_card.x - card_rect.x - pan_dx).abs() < 2.0
            && (panned_card.y - card_rect.y - pan_dy).abs() < 2.0,
        "drag pan must translate {card_key} by ({pan_dx}, {pan_dy}): {:?} -> {:?}",
        card_rect,
        panned_card
    );
    assert_hover_under_point(&panned, (sx + pan_dx, sy + pan_dy));

    // Re-enter immediately (50 ms after the drag ends) over the panned card.
    let (pcx, pcy) = center(&panned_card);
    let reenter_script = script_json(&[
        json!({
            "t": 0.1,
            "type": "drag",
            "x": sx,
            "y": sy,
            "dx": pan_dx,
            "dy": pan_dy,
            "dur": 0.1
        }),
        json!({"t": 0.25, "type": "move", "x": pcx, "y": pcy}),
    ]);
    let reentered = snapshot(&script_tree(&scratch, "reenter-pan", &reenter_script, &[]));
    assert_hover_shows(&reentered, &card_key);

    // Hover a card then drag it: the card follows the pointer, so hover stays
    // on that card and anchors to its dragged rect.
    let card_dx = 80.0;
    let card_dy = 60.0;
    let hover_then_card_drag = script_json(&[
        json!({"t": 0.1, "type": "move", "x": cx, "y": cy}),
        json!({
            "t": 0.3,
            "type": "drag",
            "x": cx,
            "y": cy,
            "dx": card_dx,
            "dy": card_dy,
            "dur": 0.1
        }),
    ]);
    let dragged = snapshot(&script_tree(
        &scratch,
        "hover-then-card-drag",
        &hover_then_card_drag,
        &[],
    ));
    let dragged_card = card_rects(&dragged)[&card_key];
    assert!(
        (center(&dragged_card).0 - (cx + card_dx)).abs() < 2.0
            && (center(&dragged_card).1 - (cy + card_dy)).abs() < 2.0,
        "card drag must move {card_key} with the pointer: expected centre \
         ({}, {}), got {:?}",
        cx + card_dx,
        cy + card_dy,
        center(&dragged_card)
    );
    assert_hover_shows(&dragged, &card_key);

    // Moving off the dragged card clears the hover.
    let (ex, ey) = empty_canvas_point(&dragged);
    let drag_then_leave = script_json(&[
        json!({"t": 0.1, "type": "move", "x": cx, "y": cy}),
        json!({
            "t": 0.3,
            "type": "drag",
            "x": cx,
            "y": cy,
            "dx": card_dx,
            "dy": card_dy,
            "dur": 0.1
        }),
        json!({"t": 0.7, "type": "move", "x": ex, "y": ey}),
    ]);
    let left = snapshot(&script_tree(
        &scratch,
        "card-drag-leave",
        &drag_then_leave,
        &[],
    ));
    assert_hover_under_point(&left, (ex, ey));
}

#[test]
fn hover_clears_or_updates_across_expand_search_and_filter() {
    let scratch = TempDir::new("stage1b-judge-hover-modes");
    let base = snapshot(&tree_of(&scratch, "base", &[]));
    let (card_key, card_rect) = first_card_with_hover_room(&base);
    let (cx, cy) = center(&card_rect);
    let chip = base
        .elements
        .iter()
        .find(|element| {
            element.key.as_deref().is_some_and(|key| {
                key.starts_with("expand-") && canvas_rect(&base).contains(&element.rect, 0.0)
            })
        })
        .expect("fixture must have an expand chip inside the canvas");
    let (chx, chy) = center(&chip.rect);
    let chip_key = chip.key.clone().expect("expand chip key");

    // Hover a card then expand: the card moves away from the old pointer and
    // no stale hover overlay may remain for it.
    let hover_then_expand = script_json(&[
        json!({"t": 0.1, "type": "move", "x": cx, "y": cy}),
        json!({"t": 0.3, "type": "tap", "x": chx, "y": chy}),
    ]);
    let expanded = snapshot(&script_tree(
        &scratch,
        "hover-then-expand",
        &hover_then_expand,
        &[],
    ));
    let expanded_keys: BTreeMap<String, Rect> = card_rects(&expanded);
    assert!(
        expanded_keys.len() > card_rects(&base).len(),
        "tapping {chip_key:?} must expand and reveal new cards"
    );
    let stale_title = card_title(&base, &card_key);
    let expanded_hover = texts_under(&expanded, "hover-card");
    assert!(
        !expanded_hover.iter().any(|text| text == &stale_title),
        "stale hover for {card_key} ({stale_title:?}) survived expansion: {expanded_hover:?}"
    );
    if !expanded_hover.is_empty() {
        let visible_titles: Vec<String> = expanded_keys
            .keys()
            .map(|key| card_title(&expanded, key))
            .collect();
        assert!(
            expanded_hover
                .iter()
                .any(|text| visible_titles.contains(text)),
            "hover-card after expansion must describe a visible card, got {expanded_hover:?}"
        );
    }

    // Hover a newly revealed card, then collapse: hover must not keep showing
    // the card that disappeared.
    let new_key = expanded_keys
        .keys()
        .find(|key| !card_rects(&base).contains_key(*key))
        .expect("expansion must reveal at least one new card")
        .clone();
    let new_rect = expanded_keys[&new_key];
    let (nx, ny) = center(&new_rect);
    let new_title = card_title(&expanded, &new_key);
    let expanded_chip = expanded
        .elements
        .iter()
        .find(|element| element.key.as_deref() == Some(chip_key.as_str()))
        .expect("expanded tree keeps the expand chip");
    let (echx, echy) = center(&expanded_chip.rect);
    let hover_new_then_collapse = script_json(&[
        json!({"t": 0.2, "type": "tap", "x": chx, "y": chy}),
        json!({"t": 0.5, "type": "move", "x": nx, "y": ny}),
        json!({"t": 0.8, "type": "tap", "x": echx, "y": echy}),
    ]);
    let collapsed = snapshot(&script_tree(
        &scratch,
        "hover-new-then-collapse",
        &hover_new_then_collapse,
        &[],
    ));
    assert!(
        collapsed.element_by_key(&new_key).is_none(),
        "collapsing must hide newly revealed {new_key}"
    );
    let collapsed_hover = texts_under(&collapsed, "hover-card");
    assert!(
        !collapsed_hover.iter().any(|text| text == &new_title),
        "stale hover for disappeared {new_key} ({new_title:?}) survived collapse: \
         {collapsed_hover:?}"
    );
    if !collapsed_hover.is_empty() {
        let visible_titles: Vec<String> = card_rects(&collapsed)
            .keys()
            .map(|key| card_title(&collapsed, key))
            .collect();
        assert!(
            collapsed_hover
                .iter()
                .any(|text| visible_titles.contains(text)),
            "hover-card after collapse must describe a visible card, got {collapsed_hover:?}"
        );
    }

    // Search typing leaves the card mounted under the pointer; hover stays
    // accurate and clears when the pointer moves off it.
    let search_script = script_json(&[
        json!({"t": 0.1, "type": "move", "x": cx, "y": cy}),
        json!({"t": 0.3, "type": "key", "name": "/"}),
        json!({"t": 0.4, "type": "type", "text": "zzzz", "every": 0.01}),
    ]);
    let searched = snapshot(&script_tree(&scratch, "hover-search", &search_script, &[]));
    assert_eq!(
        searched
            .element_by_key("search")
            .and_then(|element| element.text.as_deref()),
        Some("zzzz"),
        "search typing must reach the search field"
    );
    assert_hover_shows(&searched, &card_key);
    let (ex, ey) = empty_canvas_point(&searched);
    let search_leave = script_json(&[
        json!({"t": 0.1, "type": "move", "x": cx, "y": cy}),
        json!({"t": 0.3, "type": "key", "name": "/"}),
        json!({"t": 0.4, "type": "type", "text": "zzzz", "every": 0.01}),
        json!({"t": 0.8, "type": "move", "x": ex, "y": ey}),
    ]);
    let search_left = snapshot(&script_tree(&scratch, "search-leave", &search_leave, &[]));
    assert_hover_under_point(&search_left, (ex, ey));

    // Opening the filters menu moves the pointer off the card; applying a
    // filter and returning to the card restores an anchored hover overlay.
    let tap_filters = script_json(&[
        json!({"t": 0.1, "type": "move", "x": cx, "y": cy}),
        json!({"t": 0.3, "type": "tap", "key": "filters-button"}),
    ]);
    let filters_open = snapshot(&script_tree(
        &scratch,
        "hover-filters-open",
        &tap_filters,
        &[],
    ));
    assert!(
        filters_open.element_by_key("hover-card").is_none(),
        "hover-card for {card_key} must clear when the pointer moves to the toolbar; \
         got {:?}",
        texts_under(&filters_open, "hover-card")
    );
    let filter_then_hover = script_json(&[
        json!({"t": 0.2, "type": "tap", "key": "filters-button"}),
        json!({"t": 0.4, "type": "tap", "key": "filter-stale"}),
        json!({"t": 0.6, "type": "tap", "key": "filters-button"}),
        json!({"t": 0.8, "type": "move", "x": cx, "y": cy}),
    ]);
    let filtered = snapshot(&script_tree(
        &scratch,
        "filter-then-hover",
        &filter_then_hover,
        &[],
    ));
    assert_hover_shows(&filtered, &card_key);
}
