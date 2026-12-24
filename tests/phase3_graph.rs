//! Phase 3 acceptance: the graph pane.
//!
//! These tests drive the real binary headlessly against the `/deccy-new`
//! fixture and read the emitted element tree as JSON. They encode behaviour
//! (edges, zoom/pan, card drag, selection, marquee, expansion, search) rather
//! than styling. Where a stable key is part of the contract it is named in the
//! failure message so the implementation knows exactly what to provide.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

use serde_json::{json, Value};

const FIXTURE_STORE: &str = "/deccy-new";
const VIEWPORT: &str = "1440x900";

/// The graph viewport element (already present before Phase 3).
const CANVAS_KEY: &str = "graph-canvas";
/// The stable key Phase 3 must give the edges/lanes layer.
const EDGES_KEY: &str = "graph-edges";

static TEMP_COUNTER: AtomicUsize = AtomicUsize::new(0);

// ---------------------------------------------------------------------------
// Headless driver
// ---------------------------------------------------------------------------

/// A unique scratch directory removed when the test ends (also on panic).
struct Scratch {
    path: PathBuf,
}

impl Scratch {
    fn new(label: &str) -> Self {
        let n = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "deccy-gui-phase3-{label}-{}-{n}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create scratch directory");
        Self { path }
    }

    fn file(&self, name: &str) -> PathBuf {
        self.path.join(name)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn run(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_deccy-gui"))
        .args(args)
        .output()
        .expect("run deccy-gui binary")
}

/// Run the binary with `--tree` plus `args` and return the element tree JSON.
fn tree_with(scratch: &Scratch, name: &str, args: &[&str]) -> String {
    let tree = scratch.file(name);
    let mut argv = vec!["--tree", tree.to_str().unwrap()];
    argv.extend_from_slice(args);
    let out = run(&argv);
    assert!(
        out.status.success(),
        "deccy-gui --tree exited with {:?}\nstderr:\n{}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );
    let text = fs::read_to_string(&tree).expect("read the written element tree");
    assert!(
        text.contains("\"elements\""),
        "element tree has no elements array: {text}"
    );
    text
}

fn tree_for(scratch: &Scratch, name: &str, store: &Path) -> String {
    tree_with(
        scratch,
        name,
        &["--size", VIEWPORT, store.to_str().unwrap()],
    )
}

/// Write `script` and render the tree after replaying it headlessly.
fn script_tree(scratch: &Scratch, name: &str, script: &str, store: &Path) -> String {
    let path = scratch.file(&format!("{name}.script.json"));
    fs::write(&path, script).expect("write the input script");
    tree_with(
        scratch,
        &format!("{name}.tree.json"),
        &[
            "--script",
            path.to_str().unwrap(),
            "--size",
            VIEWPORT,
            store.to_str().unwrap(),
        ],
    )
}

/// On the git-backed fixture the history overlay starts open over the left of
/// the canvas. Interaction scripts close it with `h` first (which must not
/// move the canvas or cards) so pointer events land on the graph.
fn close_overlay(base_tree: &str) -> Vec<Value> {
    if has_key(base_tree, "history-overlay") {
        vec![json!({"t": 0.05, "type": "key", "name": "h"})]
    } else {
        Vec::new()
    }
}

fn with_close(base_tree: &str, mut events: Vec<Value>) -> String {
    let mut all = close_overlay(base_tree);
    all.append(&mut events);
    Value::Array(all).to_string()
}

// ---------------------------------------------------------------------------
// Tree helpers
// ---------------------------------------------------------------------------

fn elements(tree: &str) -> Vec<Value> {
    let value: Value = serde_json::from_str(tree).expect("the tree is JSON");
    value["elements"]
        .as_array()
        .expect("the tree has an elements array")
        .clone()
}

fn element_key(element: &Value) -> Option<&str> {
    element.get("key").and_then(Value::as_str)
}

fn rect_of(element: &Value) -> Option<[f32; 4]> {
    let rect = element.get("rect")?.as_array()?;
    Some([
        rect.first()?.as_f64()? as f32,
        rect.get(1)?.as_f64()? as f32,
        rect.get(2)?.as_f64()? as f32,
        rect.get(3)?.as_f64()? as f32,
    ])
}

fn has_key(tree: &str, key: &str) -> bool {
    elements(tree)
        .iter()
        .any(|element| element_key(element) == Some(key))
}

fn assert_key(tree: &str, key: &str) {
    assert!(
        has_key(tree, key),
        "expected a keyed element {key:?} in the graph pane\n\
         (Phase 3 must render it with `el().key({key:?})`)\ntree (truncated):\n{}",
        truncate(tree, 4000)
    );
}

fn text_of_key(tree: &str, key: &str) -> Option<String> {
    elements(tree)
        .iter()
        .find(|element| element_key(element) == Some(key))
        .and_then(|element| element.get("text"))
        .and_then(Value::as_str)
        .map(str::to_string)
}

fn texts(tree: &str) -> Vec<String> {
    elements(tree)
        .iter()
        .filter(|element| {
            matches!(
                element.get("role").and_then(Value::as_str),
                Some("text" | "heading")
            )
        })
        .filter_map(|element| element.get("text").and_then(Value::as_str))
        .map(str::to_string)
        .collect()
}

/// Keyed card elements and their window rects, keyed by the full element key.
fn card_rects(tree: &str) -> BTreeMap<String, [f32; 4]> {
    elements(tree)
        .iter()
        .filter_map(|element| {
            let key = element_key(element)?;
            if !key.starts_with("card-") {
                return None;
            }
            Some((key.to_string(), rect_of(element)?))
        })
        .collect()
}

fn card_set(tree: &str) -> std::collections::BTreeSet<String> {
    card_rects(tree).into_keys().collect()
}

/// The decision id behind a `card-<id>` key.
fn card_id(key: &str) -> &str {
    key.strip_prefix("card-").unwrap_or(key)
}

/// A card that is on screen at the standard viewport.
fn on_screen(rect: &[f32; 4]) -> bool {
    rect[0] < 1000.0 && rect[1] < 800.0
}

fn first_visible_card(rects: &BTreeMap<String, [f32; 4]>) -> String {
    rects
        .iter()
        .filter(|(_, rect)| on_screen(rect))
        .map(|(key, _)| key.clone())
        .next()
        .expect("the fixture graph must show at least one card on screen")
}

/// Discover two cards adjacent in selection order by pressing `j` twice from
/// an empty selection (the rail is gone in Stage 2).
fn adjacent_visible_pair(scratch: &Scratch, store: &Path, base_tree: &str) -> (String, String) {
    let cards = card_set(base_tree);
    let probe_one = script_tree(
        scratch,
        "adjacent-j1",
        &with_close(
            base_tree,
            vec![json!({"t": 0.10, "type": "key", "name": "j"})],
        ),
        store,
    );
    let first =
        inspector_id(&probe_one, &cards).expect("pressing j must select the first visible card");
    let probe_two = script_tree(
        scratch,
        "adjacent-j2",
        &with_close(
            base_tree,
            vec![
                json!({"t": 0.10, "type": "key", "name": "j"}),
                json!({"t": 0.25, "type": "key", "name": "j"}),
            ],
        ),
        store,
    );
    let second = inspector_id(&probe_two, &cards)
        .expect("pressing j twice must select a second visible card");
    assert_ne!(first, second, "j must move between distinct visible cards");
    let rects = card_rects(base_tree);
    let a = format!("card-{first}");
    let b = format!("card-{second}");
    assert!(
        rects.contains_key(&a) && rects.contains_key(&b),
        "the j-adjacent pair ({a:?}, {b:?}) must be on-screen cards"
    );
    (a, b)
}

/// The full node id the inspector shows for the current primary selection.
fn inspector_id(tree: &str, cards: &std::collections::BTreeSet<String>) -> Option<String> {
    let ids: std::collections::BTreeSet<String> =
        cards.iter().map(|key| card_id(key).to_string()).collect();
    texts(tree).into_iter().find(|text| ids.contains(text))
}

fn assert_no_selection(tree: &str) {
    assert!(
        texts(tree).iter().any(|text| text == "no node selected"),
        "the baseline inspector should say no node is selected\ntree (truncated):\n{}",
        truncate(tree, 4000)
    );
}

fn same_rect(a: &[f32; 4], b: &[f32; 4]) -> bool {
    a.iter().zip(b).all(|(a, b)| (a - b).abs() < 0.01)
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

// ---------------------------------------------------------------------------
// 1. Graph layers and edges
// ---------------------------------------------------------------------------

/// The canvas draws an edges layer under the cards, and the graph snapshots.
#[test]
fn graph_has_a_keyed_edges_layer_and_snapshots() {
    let scratch = Scratch::new("edges");
    let store = Path::new(FIXTURE_STORE);
    let tree = tree_for(&scratch, "edges-tree.json", store);

    assert_key(&tree, CANVAS_KEY);
    assert_key(&tree, EDGES_KEY);

    let edges = elements(&tree)
        .into_iter()
        .find(|element| element_key(element) == Some(EDGES_KEY))
        .expect("edges layer exists after assert_key");
    let rect = rect_of(&edges).expect("the edges layer has a layout rect");
    assert!(
        rect[2] > 0.0 && rect[3] > 0.0,
        "the edges layer must cover the graph canvas, got rect {rect:?}"
    );

    let png = scratch.file("graph.png");
    let out = run(&[
        "--snap",
        png.to_str().unwrap(),
        "--size",
        VIEWPORT,
        FIXTURE_STORE,
    ]);
    assert!(
        out.status.success(),
        "deccy-gui --snap exited with {:?}\nstderr:\n{}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );
    let bytes = fs::read(&png).expect("snapshot file was written");
    assert!(
        bytes.len() > 100,
        "graph snapshot PNG is suspiciously small: {} bytes",
        bytes.len()
    );
    assert_eq!(
        &bytes[..8],
        &[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a],
        "graph snapshot does not start with the PNG signature"
    );
}

// ---------------------------------------------------------------------------
// 2. Wheel zoom and pan
// ---------------------------------------------------------------------------

#[test]
fn wheel_over_the_canvas_zooms_in() {
    let scratch = Scratch::new("wheel-zoom");
    let store = Path::new(FIXTURE_STORE);
    let base = tree_for(&scratch, "base.json", store);
    let base_rects = card_rects(&base);
    let card = first_visible_card(&base_rects);
    let base_width = base_rects[&card][2];

    let zoomed = script_tree(
        &scratch,
        "zoomed",
        &with_close(
            &base,
            vec![json!({"t": 0.1, "type": "wheel", "key": CANVAS_KEY, "dy": -120})],
        ),
        store,
    );
    let zoom_width = card_rects(&zoomed)[&card][2];

    assert!(
        zoom_width > base_width * 1.05,
        "scroll-up (dy < 0) must zoom in: card {card} width {base_width} -> {zoom_width}"
    );
}

#[test]
fn shift_wheel_pans_without_zooming() {
    let scratch = Scratch::new("wheel-pan");
    let store = Path::new(FIXTURE_STORE);
    let base = tree_for(&scratch, "base.json", store);
    let rects = card_rects(&base);
    let card = first_visible_card(&rects);

    let panned = script_tree(
        &scratch,
        "panned",
        &with_close(
            &base,
            vec![json!({"t": 0.1, "type": "wheel", "key": CANVAS_KEY, "dy": -120, "shift": true})],
        ),
        store,
    );
    let after = card_rects(&panned);
    let before_rect = rects[&card];
    let after_rect = after[&card];

    assert!(
        (after_rect[0] - before_rect[0]).abs() > 0.5
            || (after_rect[1] - before_rect[1]).abs() > 0.5,
        "shift+wheel must pan the graph: card {card} stayed at {before_rect:?}"
    );
    assert!(
        (after_rect[2] - before_rect[2]).abs() < 0.1
            && (after_rect[3] - before_rect[3]).abs() < 0.1,
        "shift+wheel pans, it must not change the zoom: {before_rect:?} -> {after_rect:?}"
    );
}

// ---------------------------------------------------------------------------
// 3. Card drag
// ---------------------------------------------------------------------------

#[test]
fn dragging_a_card_moves_only_that_card() {
    let scratch = Scratch::new("card-drag");
    let store = Path::new(FIXTURE_STORE);
    let base = tree_for(&scratch, "base.json", store);
    let rects = card_rects(&base);
    let mut visible: Vec<String> = rects
        .iter()
        .filter(|(_, rect)| on_screen(rect))
        .map(|(key, _)| key.clone())
        .collect();
    assert!(
        visible.len() >= 2,
        "the fixture must show at least two cards on screen"
    );
    let dragged = visible.remove(0);
    let other = visible.remove(0);

    let tree = script_tree(
        &scratch,
        "dragged",
        &with_close(
            &base,
            vec![json!({"t": 0.1, "type": "drag", "key": dragged, "dx": 40, "dy": 30, "dur": 0.1})],
        ),
        store,
    );
    let after = card_rects(&tree);

    let before_rect = rects[&dragged];
    let after_rect = after[&dragged];
    assert!(
        (after_rect[0] - before_rect[0]).abs() > 1.0
            || (after_rect[1] - before_rect[1]).abs() > 1.0,
        "dragging {dragged:?} by (40, 30) must move it (a 4px threshold, then a card move); \
         it stayed at {before_rect:?}"
    );
    assert!(
        same_rect(&after[&other], &rects[&other]),
        "dragging {dragged:?} must not move the unrelated card {other:?}: \
         {:?} became {:?}",
        rects[&other],
        after[&other]
    );
}

// ---------------------------------------------------------------------------
// 4. Selection and multi-select
// ---------------------------------------------------------------------------

#[test]
fn tapping_a_card_selects_it_and_j_walks_to_another() {
    let scratch = Scratch::new("select");
    let store = Path::new(FIXTURE_STORE);
    let base = tree_for(&scratch, "base.json", store);
    assert_no_selection(&base);
    let cards = card_set(&base);
    let card = first_visible_card(&card_rects(&base));

    let tapped = script_tree(
        &scratch,
        "tapped",
        &with_close(&base, vec![json!({"t": 0.1, "type": "tap", "key": card})]),
        store,
    );
    assert!(
        !texts(&tapped).iter().any(|text| text == "no node selected"),
        "tapping a card must select it and fill the inspector"
    );
    assert_eq!(
        inspector_id(&tapped, &cards).as_deref(),
        Some(card_id(&card)),
        "the inspector must show the full id of the tapped card {card:?}"
    );
    assert!(
        texts(&tapped).iter().any(|text| text == "Claims"),
        "the inspector must show the selected node's details (Claims section)"
    );

    let walked = script_tree(
        &scratch,
        "walked",
        &with_close(
            &base,
            vec![
                json!({"t": 0.1, "type": "tap", "key": card}),
                json!({"t": 0.3, "type": "key", "name": "j"}),
            ],
        ),
        store,
    );
    let next =
        inspector_id(&walked, &cards).expect("after j the inspector still shows a selected card");
    assert_ne!(
        next,
        card_id(&card),
        "j must move the selection to another visible node"
    );
}

#[test]
fn shift_extends_and_cmd_toggles_multi_selection() {
    let scratch = Scratch::new("multiselect");
    let store = Path::new(FIXTURE_STORE);
    let base = tree_for(&scratch, "base.json", store);
    let cards = card_set(&base);
    let (a, b) = adjacent_visible_pair(&scratch, store, &base);

    // shift extends A..B (primary B, extra A); cmd-clicking the extra A removes
    // it and must leave B primary.
    let tree = script_tree(
        &scratch,
        "toggle-extra",
        &with_close(
            &base,
            vec![
                json!({"t": 0.1, "type": "tap", "key": a}),
                json!({"t": 0.2, "hold": "shift"}),
                json!({"t": 0.3, "type": "tap", "key": b}),
                json!({"t": 0.4, "hold": ""}),
                json!({"t": 0.5, "hold": "cmd"}),
                json!({"t": 0.6, "type": "tap", "key": a}),
                json!({"t": 0.7, "hold": ""}),
            ],
        ),
        store,
    );
    assert_eq!(
        inspector_id(&tree, &cards).as_deref(),
        Some(card_id(&b)),
        "cmd-clicking the selected extra {a:?} must remove it and keep {b:?} primary"
    );

    // shift extends A..B; cmd-clicking the primary B promotes the remaining
    // selected extra A.
    let tree = script_tree(
        &scratch,
        "toggle-primary",
        &with_close(
            &base,
            vec![
                json!({"t": 0.1, "type": "tap", "key": a}),
                json!({"t": 0.2, "hold": "shift"}),
                json!({"t": 0.3, "type": "tap", "key": b}),
                json!({"t": 0.4, "hold": ""}),
                json!({"t": 0.5, "hold": "cmd"}),
                json!({"t": 0.6, "type": "tap", "key": b}),
                json!({"t": 0.7, "hold": ""}),
            ],
        ),
        store,
    );
    assert_eq!(
        inspector_id(&tree, &cards).as_deref(),
        Some(card_id(&a)),
        "cmd-clicking the primary {b:?} must promote the remaining selected extra {a:?}"
    );
}

// ---------------------------------------------------------------------------
// 5. Marquee, expansion, fit and context menu
// ---------------------------------------------------------------------------

#[test]
fn platform_drag_on_empty_canvas_marquee_selects_cards() {
    let scratch = Scratch::new("marquee");
    let store = Path::new(FIXTURE_STORE);
    let base = tree_for(&scratch, "base.json", store);
    let cards = card_set(&base);
    let rects = card_rects(&base);
    let target = first_visible_card(&rects);
    let target_rect = rects[&target];
    let canvas = elements(&base)
        .into_iter()
        .find(|element| element_key(element) == Some(CANVAS_KEY))
        .and_then(|element| rect_of(&element))
        .expect("graph canvas has a rect");

    // An empty point near the canvas origin: above/left of every card.
    let mut start = None;
    'search: for y in 0..20 {
        for x in 0..20 {
            let point = (
                canvas[0] + 5.0 + x as f32 * 10.0,
                canvas[1] + 5.0 + y as f32 * 10.0,
            );
            let inside_card = rects.values().any(|rect| {
                point.0 >= rect[0]
                    && point.0 <= rect[0] + rect[2]
                    && point.1 >= rect[1]
                    && point.1 <= rect[1] + rect[3]
            });
            if !inside_card {
                start = Some(point);
                break 'search;
            }
        }
    }
    let (start_x, start_y) = start.expect("the canvas has an empty point to start a marquee");
    let dx = target_rect[0] + target_rect[2] / 2.0 - start_x;
    let dy = target_rect[1] + target_rect[3] / 2.0 - start_y;

    // On macOS the platform modifier is cmd; the legacy pane starts a marquee
    // on a platform-modified primary drag.
    let tree = script_tree(
        &scratch,
        "marquee",
        &with_close(
            &base,
            vec![
                json!({"t": 0.1, "hold": "cmd"}),
                json!({"t": 0.2, "type": "drag", "x": start_x, "y": start_y, "dx": dx, "dy": dy, "dur": 0.1}),
                json!({"t": 0.4, "hold": ""}),
            ],
        ),
        store,
    );
    assert!(
        !texts(&tree).iter().any(|text| text == "no node selected"),
        "a platform-drag marquee over {target:?} must select the cards it covers"
    );
    let selected =
        inspector_id(&tree, &cards).expect("the marquee selection reaches the inspector");
    assert!(
        cards.contains(&format!("card-{selected}")),
        "the marquee selected {selected:?}, which is not a visible card"
    );
}

#[test]
fn tapping_an_expand_control_changes_the_visible_cards() {
    let scratch = Scratch::new("expand");
    let store = Path::new(FIXTURE_STORE);
    let base = tree_for(&scratch, "base.json", store);
    let before = card_set(&base);
    let expand_keys: Vec<String> = elements(&base)
        .iter()
        .filter_map(|element| {
            let key = element_key(element)?;
            let rect = rect_of(element)?;
            (key.starts_with("expand-") && on_screen(&rect)).then(|| key.to_string())
        })
        .take(5)
        .collect();
    assert!(
        !expand_keys.is_empty(),
        "Phase 3 must render an expand control (key `expand-<id>`) on expandable decisions"
    );

    let mut changed = None;
    for (index, key) in expand_keys.iter().enumerate() {
        let tree = script_tree(
            &scratch,
            &format!("expand-{index}"),
            &with_close(&base, vec![json!({"t": 0.1, "type": "tap", "key": key})]),
            store,
        );
        if card_set(&tree) != before {
            changed = Some(key.clone());
            break;
        }
    }
    assert!(
        changed.is_some(),
        "tapping an expand control must reveal or hide cards (expansion state must \
         drive the graph layout); tried {expand_keys:?} and the card set never changed"
    );
}

#[test]
fn fit_restores_the_baseline_view() {
    let scratch = Scratch::new("fit");
    let store = Path::new(FIXTURE_STORE);
    let base = tree_for(&scratch, "base.json", store);
    let rects = card_rects(&base);
    let card = first_visible_card(&rects);

    let panned = script_tree(
        &scratch,
        "panned",
        &with_close(
            &base,
            vec![json!({"t": 0.1, "type": "wheel", "key": CANVAS_KEY, "dy": -120, "shift": true})],
        ),
        store,
    );
    assert!(
        !same_rect(&card_rects(&panned)[&card], &rects[&card]),
        "shift+wheel should have moved {card:?} before fit is tested"
    );

    let fitted = script_tree(
        &scratch,
        "fitted",
        &with_close(
            &base,
            vec![
                json!({"t": 0.1, "type": "wheel", "key": CANVAS_KEY, "dy": -120, "shift": true}),
                json!({"t": 0.3, "type": "key", "name": "f"}),
            ],
        ),
        store,
    );
    assert!(
        same_rect(&card_rects(&fitted)[&card], &rects[&card]),
        "f must fit/reset the graph: {card:?} should return to its baseline rect \
         {:?}, got {:?}",
        rects[&card],
        card_rects(&fitted)[&card]
    );
}

#[test]
fn secondary_click_on_a_card_opens_the_context_menu() {
    let scratch = Scratch::new("context");
    let store = Path::new(FIXTURE_STORE);
    let base = tree_for(&scratch, "base.json", store);
    let card = first_visible_card(&card_rects(&base));
    let tree = script_tree(
        &scratch,
        "secondary",
        &with_close(
            &base,
            vec![json!({"t": 0.1, "type": "secondary-click", "key": card})],
        ),
        store,
    );
    assert_key(&tree, "context-menu");
}

// ---------------------------------------------------------------------------
// 6. Search spotlight
// ---------------------------------------------------------------------------

#[test]
fn search_affects_the_graph_without_dropping_the_store() {
    let scratch = Scratch::new("search");
    let store = Path::new(FIXTURE_STORE);
    let base = tree_for(&scratch, "base.json", store);
    let base_cards = card_rects(&base);

    let script = json!([
        {"t": 0.1, "type": "key", "name": "/"},
        {"t": 0.2, "type": "type", "text": "storage", "every": 0.01}
    ])
    .to_string();
    let searched = script_tree(&scratch, "searched", &script, store);
    assert_eq!(
        text_of_key(&searched, "search").as_deref(),
        Some("storage"),
        "the typed query should reach the search field"
    );

    let after = card_rects(&searched);
    let dimmed = elements(&searched)
        .iter()
        .filter(|element| element_key(element).is_some_and(|key| key.starts_with("card-")))
        .filter(|element| {
            element
                .get("opacity")
                .and_then(Value::as_f64)
                .is_some_and(|opacity| opacity < 1.0)
        })
        .count();
    assert!(
        after.len() < base_cards.len() || dimmed > 0,
        "with an active search the graph must dim (opacity < 1) or hide non-matching cards; \
         {} cards before, {} after, {dimmed} dimmed",
        base_cards.len(),
        after.len()
    );
}

// ---------------------------------------------------------------------------
// Added by the Phase 3 review: behaviour the contract did not pin down.
// ---------------------------------------------------------------------------

fn rect_by_key(tree: &str, key: &str) -> Option<[f32; 4]> {
    elements(tree)
        .iter()
        .find(|element| element_key(element) == Some(key))
        .and_then(rect_of)
}

fn index_by_key(tree: &str, key: &str) -> Option<usize> {
    elements(tree)
        .iter()
        .position(|element| element_key(element) == Some(key))
}

fn rect_of_text(tree: &str, wanted: &str) -> Option<[f32; 4]> {
    elements(tree)
        .iter()
        .find(|element| element.get("text").and_then(Value::as_str) == Some(wanted))
        .and_then(rect_of)
}

fn centre_of(rect: &[f32; 4]) -> (f32, f32) {
    (rect[0] + rect[2] / 2.0, rect[1] + rect[3] / 2.0)
}

/// The edges layer is canvas-aligned and painted before every card.
#[test]
fn the_edges_layer_covers_the_canvas_and_paints_below_the_cards() {
    let scratch = Scratch::new("edges-layer");
    let tree = tree_for(&scratch, "base.json", Path::new(FIXTURE_STORE));
    let canvas = rect_by_key(&tree, CANVAS_KEY).expect("canvas rect");
    let edges = rect_by_key(&tree, EDGES_KEY).expect("edges rect");
    assert!(
        same_rect(&edges, &canvas),
        "the {EDGES_KEY:?} layer must cover exactly the canvas {canvas:?}, got {edges:?}"
    );
    let edges_index = index_by_key(&tree, EDGES_KEY).expect("edges index");
    let first_card = elements(&tree)
        .iter()
        .position(|element| element_key(element).is_some_and(|key| key.starts_with("card-")))
        .expect("at least one card");
    assert!(
        edges_index < first_card,
        "edges must paint under the cards: edges at {edges_index}, first card at {first_card}"
    );
}

/// A wheel step anchors the world point under the cursor: every card centre
/// moves by the same ratio about that anchor.
#[test]
fn wheel_zoom_keeps_the_world_point_under_the_cursor_fixed() {
    let scratch = Scratch::new("zoom-anchor");
    let store = Path::new(FIXTURE_STORE);
    let base = tree_for(&scratch, "base.json", store);
    let rects = card_rects(&base);
    let card = first_visible_card(&rects);
    let canvas = rect_by_key(&base, CANVAS_KEY).expect("canvas rect");
    // An empty canvas point, inside the pane.
    let anchor = (canvas[0] + 10.0, canvas[1] + 24.0);

    let zoomed = script_tree(
        &scratch,
        "zoomed",
        &with_close(
            &base,
            vec![json!({"t": 0.1, "type": "wheel", "x": anchor.0, "y": anchor.1, "dy": -120})],
        ),
        store,
    );
    let before = rects[&card];
    let after = card_rects(&zoomed)[&card];
    let ratio = after[2] / before[2];
    assert!(
        ratio > 1.0,
        "scroll-up must zoom in: {before:?} -> {after:?}"
    );
    let (before_x, before_y) = centre_of(&before);
    let (after_x, after_y) = centre_of(&after);
    let expected_x = anchor.0 + (before_x - anchor.0) * ratio;
    let expected_y = anchor.1 + (before_y - anchor.1) * ratio;
    assert!(
        (after_x - expected_x).abs() < 1.5 && (after_y - expected_y).abs() < 1.5,
        "zoom must keep the point under the cursor fixed: expected {card:?} centre \
         ({expected_x:.2}, {expected_y:.2}) for anchor {anchor:?} and ratio {ratio:.4}, \
         got ({after_x:.2}, {after_y:.2})"
    );
}

/// A press that travels less than 4 points is a click, not a card move.
#[test]
fn card_drag_respects_the_four_point_threshold() {
    let scratch = Scratch::new("drag-threshold");
    let store = Path::new(FIXTURE_STORE);
    let base = tree_for(&scratch, "base.json", store);
    let rects = card_rects(&base);
    let card = first_visible_card(&rects);

    let small = script_tree(
        &scratch,
        "small",
        &with_close(
            &base,
            vec![json!({"t": 0.1, "type": "drag", "key": card, "dx": 2, "dy": 2, "dur": 0.1})],
        ),
        store,
    );
    assert!(
        same_rect(&card_rects(&small)[&card], &rects[&card]),
        "a (2, 2) press is a click (under the 4pt threshold) and must not move {card:?}: \
         {:?} became {:?}",
        rects[&card],
        card_rects(&small)[&card]
    );

    let big = script_tree(
        &scratch,
        "big",
        &with_close(
            &base,
            vec![json!({"t": 0.1, "type": "drag", "key": card, "dx": 40, "dy": 30, "dur": 0.1})],
        ),
        store,
    );
    let moved = card_rects(&big)[&card];
    assert!(
        (moved[0] - rects[&card][0]).abs() > 1.0 || (moved[1] - rects[&card][1]).abs() > 1.0,
        "past the threshold {card:?} must move: {:?} stayed {:?}",
        rects[&card],
        moved
    );
}

/// `expand all` in the actions menu must rebuild the graph, not just the rail.
#[test]
fn expand_all_from_the_actions_menu_updates_the_graph() {
    let scratch = Scratch::new("expand-all");
    let store = Path::new(FIXTURE_STORE);
    let base = tree_for(&scratch, "base.json", store);
    let before = card_set(&base);
    let menu = script_tree(
        &scratch,
        "menu",
        &json!([{"t": 0.1, "type": "tap", "key": "actions-button"}]).to_string(),
        store,
    );
    let row = rect_of_text(&menu, "expand all").expect("actions menu lists expand all");
    let (x, y) = centre_of(&row);
    let expanded = script_tree(
        &scratch,
        "expanded",
        &json!([
            {"t": 0.1, "type": "tap", "key": "actions-button"},
            {"t": 0.3, "type": "tap", "x": x, "y": y}
        ])
        .to_string(),
        store,
    );
    let after = card_set(&expanded);
    assert!(
        after.len() > before.len(),
        "expand all must rebuild the graph layout: {} cards before, {} after",
        before.len(),
        after.len()
    );
}

/// The expand chip drawn on a graph card must actually take the press.
#[test]
fn a_graph_card_expand_control_toggles_expansion() {
    let scratch = Scratch::new("card-expand");
    let store = Path::new(FIXTURE_STORE);
    let base = tree_for(&scratch, "base.json", store);
    let canvas = rect_by_key(&base, CANVAS_KEY).expect("canvas rect");
    let before = card_set(&base);
    let chip = elements(&base)
        .iter()
        .filter_map(|element| {
            let key = element_key(element)?;
            let rect = rect_of(element)?;
            (key.starts_with("expand-") && rect[0] >= canvas[0] && rect[0] <= canvas[0] + canvas[2])
                .then(|| key.to_string())
        })
        .next()
        .expect("the graph draws an expand control on an expandable card");
    let tree = script_tree(
        &scratch,
        "toggled",
        &with_close(&base, vec![json!({"t": 0.1, "type": "tap", "key": chip})]),
        store,
    );
    assert_ne!(
        card_set(&tree),
        before,
        "tapping the graph card's own expand control {chip:?} must reveal or hide cards; \
         the card set did not change"
    );
}

/// A click on empty canvas clears the selection (the legacy pane did).
#[test]
fn clicking_empty_canvas_clears_the_selection() {
    let scratch = Scratch::new("empty-click");
    let store = Path::new(FIXTURE_STORE);
    let base = tree_for(&scratch, "base.json", store);
    let card = first_visible_card(&card_rects(&base));
    let canvas = rect_by_key(&base, CANVAS_KEY).expect("canvas rect");
    let tree = script_tree(
        &scratch,
        "cleared",
        &with_close(
            &base,
            vec![
                json!({"t": 0.1, "type": "tap", "key": card}),
                json!({"t": 0.3, "type": "drag", "x": canvas[0] + 10.0, "y": canvas[1] + 10.0,
                 "dx": 2, "dy": 2, "dur": 0.05}),
            ],
        ),
        store,
    );
    assert_no_selection(&tree);
}

/// `reset` drops manual card positions and restores the automatic layout.
#[test]
fn reset_restores_the_automatic_layout_after_a_card_drag() {
    let scratch = Scratch::new("reset-layout");
    let store = Path::new(FIXTURE_STORE);
    let base = tree_for(&scratch, "base.json", store);
    let rects = card_rects(&base);
    let card = first_visible_card(&rects);
    let tree = script_tree(
        &scratch,
        "reset",
        &with_close(
            &base,
            vec![
                json!({"t": 0.1, "type": "drag", "key": card, "dx": 40, "dy": 30, "dur": 0.1}),
                json!({"t": 0.4, "type": "tap", "key": "reset-button"}),
            ],
        ),
        store,
    );
    assert!(
        same_rect(&card_rects(&tree)[&card], &rects[&card]),
        "reset must drop manual card positions: {card:?} was {:?}, now {:?}",
        rects[&card],
        card_rects(&tree)[&card]
    );
}

/// Stage 2 removes the graph header's `−`, zoom %, `+` and `fit` controls;
/// wheel zoom and the `f` key remain the zoom/fit affordances.
#[test]
fn graph_header_zoom_buttons_are_removed_and_wheel_zoom_remains() {
    let scratch = Scratch::new("zoom-controls");
    let store = Path::new(FIXTURE_STORE);
    let base = tree_for(&scratch, "base.json", store);
    let canvas = rect_by_key(&base, CANVAS_KEY).expect("canvas rect");
    for element in elements(&base) {
        let Some(text) = element.get("text").and_then(Value::as_str) else {
            continue;
        };
        let rect = rect_of(&element).unwrap_or([0.0; 4]);
        if rect[1] >= canvas[1] {
            continue;
        }
        assert!(
            !matches!(text, "+" | "−" | "fit"),
            "old header zoom button {text:?} must be gone"
        );
        assert!(
            !text.ends_with('%'),
            "old zoom percentage text {text:?} must be gone"
        );
    }

    let card = first_visible_card(&card_rects(&base));
    let before = card_rects(&base)[&card][2];
    let zoomed = script_tree(
        &scratch,
        "wheel-zoomed",
        &with_close(
            &base,
            vec![json!({"t": 0.1, "type": "wheel", "key": CANVAS_KEY, "dy": -120})],
        ),
        store,
    );
    let after = card_rects(&zoomed)[&card][2];
    assert!(
        after > before * 1.05,
        "wheel over the canvas must still zoom in: {before} -> {after}"
    );
}

fn card_fill(tree: &str, key: &str) -> Option<String> {
    elements(tree)
        .iter()
        .find(|element| element_key(element) == Some(key))
        .and_then(|element| element.get("fill"))
        .and_then(Value::as_str)
        .map(str::to_string)
}

/// Shift-extension makes two cards selected, so both must draw as selected.
/// The highlight is read from the app's own single-selection fill rather than
/// a hard-coded colour.
#[test]
fn every_selected_card_is_highlighted_in_the_graph() {
    let scratch = Scratch::new("multi-highlight");
    let store = Path::new(FIXTURE_STORE);
    let base = tree_for(&scratch, "base.json", store);
    let (a, b) = adjacent_visible_pair(&scratch, store, &base);

    let single = script_tree(
        &scratch,
        "single",
        &with_close(&base, vec![json!({"t": 0.1, "type": "tap", "key": a})]),
        store,
    );
    let selected_fill = card_fill(&single, &a).expect("the tapped card has a fill");
    assert_ne!(
        Some(selected_fill.clone()),
        card_fill(&base, &a),
        "tapping {a:?} must change its fill"
    );

    let multi = script_tree(
        &scratch,
        "multi",
        &with_close(
            &base,
            vec![
                json!({"t": 0.1, "type": "tap", "key": a}),
                json!({"t": 0.2, "hold": "shift"}),
                json!({"t": 0.3, "type": "tap", "key": b}),
                json!({"t": 0.4, "hold": ""}),
            ],
        ),
        store,
    );
    let highlighted: Vec<String> = card_rects(&multi)
        .keys()
        .filter(|key| card_fill(&multi, key).as_deref() == Some(selected_fill.as_str()))
        .cloned()
        .collect();
    assert_eq!(
        highlighted.len(),
        2,
        "after shift-extending {a:?}..{b:?} both cards must draw selected, got {highlighted:?}"
    );
}
