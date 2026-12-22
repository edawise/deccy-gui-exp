//! RED tests for "stop recalculating the arrangement each time".
//!
//! Desired behavior: the arrangement of already-visible cards is computed once
//! per arrangement change (model reload, hide-connectors toggle, group-by-type /
//! layout-mode toggle, manual drag, reset) and visibility changes (expand /
//! collapse / expand-all / collapse-all / search reveal+clear / diff enter+leave)
//! only filter cards in/out of that fixed arrangement. A card that is visible
//! before and after such a visibility change must keep the exact same rect;
//! newly visible cards appear at their precomputed positions; hidden cards
//! disappear without moving the rest. In grouped modes the rects of lanes that
//! were non-empty before the visibility change must likewise stay fixed (new
//! lanes/clusters may appear for newly revealed types).
//!
//! These tests are deliberately AppView behaviour tests (world rects in
//! `view.layout`), not source-string tests and not tied to any particular new
//! pure API: the implementation may cache a full arrangement and filter it
//! (e.g. a `filter_layout(full, visible)` helper), or keep per-card positions
//! keyed by id, as long as the visible rects are stable.
//!
//! Fixture graph (store on disk, decisions + one connector per link):
//!   root(alpha) -> left(beta)  -> lc1(gamma), lc2(beta, title "SearchTargetLeaf")
//!               -> right(alpha)-> rc1(gamma), rc2(alpha)
//!   iso(omega) isolated root.
//! Collapsed, the visible roots are root and iso only. Expanding root reveals
//! left+right (+connectors); expanding left/right reveals their children.
//! Under the current code each visibility change re-runs the layout over the
//! visible subset (re-centred ranks / rebuilt lanes / re-tiled clusters), so
//! previously visible cards move and every stability assertion below fails.

use std::collections::BTreeMap;
use std::fs;
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::layout::Rect;
use crate::settings::GroupLayout;

// ---- disk store fixture ----

static NEXT_ROOT: AtomicUsize = AtomicUsize::new(0);

struct BranchStore {
    root: std::path::PathBuf,
    root_id: String,
    left: String,
    right: String,
    lc1: String,
    lc2: String,
    lc3: String,
    rc1: String,
    rc2: String,
    iso: String,
    k_root_left: String,
    k_root_right: String,
    k_left_lc1: String,
    k_left_lc2: String,
    k_left_lc3: String,
    k_right_rc1: String,
    k_right_rc2: String,
}

impl BranchStore {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!(
            "deccy-gui-layout-stability-{}-{}",
            std::process::id(),
            NEXT_ROOT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join(".deccy/nodes")).expect("nodes dir");
        let zero = "0".repeat(64);
        let write_decision = |id: &str, title: &str, ty: &str| {
            fs::write(
                root.join(".deccy/nodes").join(format!("{id}.json")),
                format!(
                    "{{\"claims\":{{}},\"id\":\"{id}\",\"kind\":\"decision\",\"rationale\":null,\"title\":\"{title}\",\"type\":\"{ty}\"}}\n"
                ),
            )
            .expect("write decision fixture");
        };
        let write_connector = |id: &str, premise: &str, conclusion: &str| {
            fs::write(
                root.join(".deccy/nodes").join(format!("{id}.json")),
                format!(
                    "{{\"claims\":{{}},\"id\":\"{id}\",\"kind\":\"connector\",\"rationale\":null,\"title\":\"Check{id}\",\"type\":\"non-contradiction\",\"head\":[{{\"at\":\"{zero}\",\"id\":\"{conclusion}\"}}],\"tail\":[{{\"at\":\"{zero}\",\"id\":\"{premise}\"}}]}}\n"
                ),
            )
            .expect("write connector fixture");
        };
        let (root_id, left, right, lc1, lc2, lc3, rc1, rc2, iso) = (
            "k".repeat(32),
            "l".repeat(32),
            "m".repeat(32),
            "n".repeat(32),
            "o".repeat(32),
            "y".repeat(32),
            "p".repeat(32),
            "q".repeat(32),
            "r".repeat(32),
        );
        write_decision(&root_id, "RootAlpha", "alpha");
        write_decision(&left, "LeftBeta", "beta");
        write_decision(&right, "RightAlpha", "alpha");
        write_decision(&lc1, "LeftChildOne", "gamma");
        write_decision(&lc2, "SearchTargetLeaf", "beta");
        write_decision(&lc3, "LeftChildThree", "beta");
        write_decision(&rc1, "RightChildOne", "gamma");
        write_decision(&rc2, "RightChildTwo", "alpha");
        write_decision(&iso, "IsolatedOmega", "omega");
        let (k_root_left, k_root_right, k_left_lc1, k_left_lc2, k_left_lc3, k_right_rc1, k_right_rc2) = (
            "s".repeat(32),
            "t".repeat(32),
            "u".repeat(32),
            "v".repeat(32),
            "z".repeat(32),
            "w".repeat(32),
            "x".repeat(32),
        );
        write_connector(&k_root_left, &root_id, &left);
        write_connector(&k_root_right, &root_id, &right);
        write_connector(&k_left_lc1, &left, &lc1);
        write_connector(&k_left_lc2, &left, &lc2);
        write_connector(&k_left_lc3, &left, &lc3);
        write_connector(&k_right_rc1, &right, &rc1);
        write_connector(&k_right_rc2, &right, &rc2);
        Self {
            root,
            root_id,
            left,
            right,
            lc1,
            lc2,
            lc3,
            rc1,
            rc2,
            iso,
            k_root_left,
            k_root_right,
            k_left_lc1,
            k_left_lc2,
            k_left_lc3,
            k_right_rc1,
            k_right_rc2,
        }
    }
}

impl Drop for BranchStore {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn mount_branch<'a>(
    cx: &'a mut gpui::TestAppContext,
) -> (
    BranchStore,
    std::rc::Rc<std::cell::RefCell<Option<gpui::Entity<crate::view::AppView>>>>,
    &'a mut gpui::VisualTestContext,
) {
    use gpui::AppContext as _;
    use std::cell::RefCell;
    use std::rc::Rc;
    cx.update(|cx| {
        gpui::init(cx);
        crate::theme::install(cx);
    });
    let store = BranchStore::new();
    let root = store.root.clone();
    let captured = Rc::new(RefCell::new(None));
    let capture = captured.clone();
    let (_, window) = cx.add_window_view(move |window, cx| {
        let view = cx.new(|cx| crate::view::AppView::new(root, None, window, cx));
        *capture.borrow_mut() = Some(view.clone());
        gpui::component::Root::new(view, window, cx)
    });
    (store, captured, window)
}

// ---- snapshot helpers ----

#[derive(Debug, Clone, PartialEq)]
struct Snapshot {
    cards: BTreeMap<String, Rect>,
    /// kind_type (None = untyped/ghost lane) -> lane/cluster rect.
    lanes: BTreeMap<Option<String>, Rect>,
}

fn snapshot(
    view: &gpui::Entity<crate::view::AppView>,
    cx: &mut gpui::VisualTestContext,
) -> Snapshot {
    view.read_with(cx, |view: &crate::view::AppView, _| {
        let layout = view.layout.as_ref().expect("layout must be built");
        Snapshot {
            cards: layout
                .cards
                .iter()
                .map(|card| (card.id.clone(), card.rect))
                .collect(),
            lanes: layout
                .lanes
                .iter()
                .map(|lane| (lane.kind_type.clone(), lane.rect))
                .collect(),
        }
    })
}

/// Every card (and lane) present in both snapshots must have the identical
/// rect. Panics listing each moved card/lane with before/after rects.
fn assert_stable(before: &Snapshot, after: &Snapshot, context: &str) {
    let mut moved: Vec<String> = Vec::new();
    for (id, rect) in &before.cards {
        match after.cards.get(id) {
            Some(now) if now != rect => {
                moved.push(format!("card {id}: {rect:?} -> {now:?}"));
            }
            Some(_) => {}
            None => moved.push(format!("card {id}: disappeared (was {rect:?})")),
        }
    }
    for (key, rect) in &before.lanes {
        match after.lanes.get(key) {
            Some(now) if now != rect => {
                moved.push(format!("lane {key:?}: {rect:?} -> {now:?}"));
            }
            Some(_) => {}
            None => moved.push(format!("lane {key:?}: disappeared (was {rect:?})")),
        }
    }
    assert!(
        moved.is_empty(),
        "{context}: previously visible cards/lanes must not move when visibility \
         changes (arrangement is computed once, visibility only filters); moved:\n{}",
        moved.join("\n")
    );
}

/// Like `assert_stable` but only for cards still present after (collapse: the
/// hidden ones are expected to be gone, the rest must not move).
fn assert_remaining_stable(before: &Snapshot, after: &Snapshot, context: &str) {
    let mut moved: Vec<String> = Vec::new();
    for (id, rect) in &before.cards {
        if let Some(now) = after.cards.get(id) {
            if now != rect {
                moved.push(format!("card {id}: {rect:?} -> {now:?}"));
            }
        }
    }
    for (key, rect) in &before.lanes {
        if let Some(now) = after.lanes.get(key) {
            if now != rect {
                moved.push(format!("lane {key:?}: {rect:?} -> {now:?}"));
            }
        }
    }
    assert!(
        moved.is_empty(),
        "{context}: cards/lanes that remain visible must not move when other \
         cards are hidden; moved:\n{}",
        moved.join("\n")
    );
}

fn assert_present(snap: &Snapshot, ids: &[&str], context: &str) {
    for id in ids {
        assert!(
            snap.cards.contains_key(*id),
            "{context}: card {id} must be visible; visible: {:?}",
            snap.cards.keys().collect::<Vec<_>>()
        );
    }
}

fn assert_absent(snap: &Snapshot, ids: &[&str], context: &str) {
    for id in ids {
        assert!(
            !snap.cards.contains_key(*id),
            "{context}: card {id} must be hidden; visible: {:?}",
            snap.cards.keys().collect::<Vec<_>>()
        );
    }
}

fn set_view_mode(
    view: &gpui::Entity<crate::view::AppView>,
    cx: &mut gpui::VisualTestContext,
    grouped: bool,
    layout: GroupLayout,
) {
    view.update(cx, |view, _| {
        view.group_by_type = grouped;
        view.group_layout = layout;
        view.rebuild_layout();
    });
}

// ---- 1. flow expand stability ----

#[gpui::test]
fn layout_stability_flow_expand_keeps_previously_visible_cards_fixed(
    cx: &mut gpui::TestAppContext,
) {
    let (store, captured, mut vcx) = mount_branch(cx);
    let view = captured.borrow().clone().expect("capture AppView");
    set_view_mode(&view, &mut vcx, false, GroupLayout::Lanes);

    let before = snapshot(&view, &mut vcx);
    assert_present(&before, &[&store.root_id, &store.iso], "premise: collapsed roots");
    assert_absent(&before, &[&store.left, &store.right], "premise: children hidden");

    // Expand the root: left/right (+connectors) appear; root and iso must not move.
    let root_id = store.root_id.clone();
    view.update(vcx, |view, cx| view.toggle_expansion(&root_id, cx));
    let after = snapshot(&view, &mut vcx);
    assert_present(
        &after,
        &[&store.left, &store.right, &store.k_root_left, &store.k_root_right],
        "expanding root reveals its direct neighbours",
    );
    assert_stable(&before, &after, "flow: expanding root");

    // Expand one sibling: everything visible so far must stay put, and the
    // other sibling remains visible.
    let left = store.left.clone();
    view.update(vcx, |view, cx| view.toggle_expansion(&left, cx));
    let after2 = snapshot(&view, &mut vcx);
    assert_present(
        &after2,
        &[&store.lc1, &store.lc2, &store.right],
        "expanding left reveals its children; right stays visible",
    );
    assert_stable(&after, &after2, "flow: expanding left sibling");

    // Expand the other sibling: still nothing previously visible may move.
    let right = store.right.clone();
    view.update(vcx, |view, cx| view.toggle_expansion(&right, cx));
    let after3 = snapshot(&view, &mut vcx);
    assert_present(&after3, &[&store.rc1, &store.rc2], "expanding right reveals its children");
    assert_stable(&after2, &after3, "flow: expanding right sibling");
}

// ---- 2. collapse stability ----

#[gpui::test]
fn layout_stability_flow_collapse_keeps_remaining_cards_fixed(cx: &mut gpui::TestAppContext) {
    let (store, captured, mut vcx) = mount_branch(cx);
    let view = captured.borrow().clone().expect("capture AppView");
    set_view_mode(&view, &mut vcx, false, GroupLayout::Lanes);
    view.update(vcx, |view, cx| view.expand_all(cx));
    let before = snapshot(&view, &mut vcx);
    assert_present(
        &before,
        &[&store.root_id, &store.left, &store.right, &store.lc1, &store.lc2, &store.rc1, &store.rc2, &store.iso],
        "premise: expand_all shows the whole branching graph",
    );

    // Collapse left: its children (and their connectors) disappear, every
    // remaining card keeps its rect.
    let left = store.left.clone();
    view.update(vcx, |view, cx| view.toggle_expansion(&left, cx));
    let after = snapshot(&view, &mut vcx);
    assert_absent(
        &after,
        &[&store.lc1, &store.lc2, &store.k_left_lc1, &store.k_left_lc2],
        "collapsing left hides its reveal contribution",
    );
    assert_present(&after, &[&store.left, &store.right, &store.rc1], "siblings stay");
    assert_remaining_stable(&before, &after, "flow: collapsing left");

    // Collapse root: left/right subtrees hide; root and iso keep their rects.
    let root_id = store.root_id.clone();
    view.update(vcx, |view, cx| view.toggle_expansion(&root_id, cx));
    let after2 = snapshot(&view, &mut vcx);
    assert_absent(
        &after2,
        &[&store.left, &store.right, &store.rc1, &store.rc2, &store.k_root_left, &store.k_root_right],
        "collapsing root hides its reveal contribution",
    );
    assert_present(&after2, &[&store.root_id, &store.iso], "roots remain");
    assert_remaining_stable(&after, &after2, "flow: collapsing root");
}

// ---- 3a. grouped lanes stability ----

#[gpui::test]
fn layout_stability_grouped_lanes_expand_collapse_keeps_existing_cards_and_lanes_fixed(
    cx: &mut gpui::TestAppContext,
) {
    let (store, captured, mut vcx) = mount_branch(cx);
    let view = captured.borrow().clone().expect("capture AppView");
    set_view_mode(&view, &mut vcx, true, GroupLayout::Lanes);

    let before = snapshot(&view, &mut vcx);
    assert_present(&before, &[&store.root_id, &store.iso], "premise: collapsed roots");
    assert!(
        before.lanes.contains_key(&Some("alpha".to_string()))
            && before.lanes.contains_key(&Some("omega".to_string())),
        "premise: alpha and omega lanes exist initially: {:?}",
        before.lanes.keys().collect::<Vec<_>>()
    );

    // Expanding root brings in beta/gamma/non-contradiction lanes, but the
    // pre-existing alpha/omega lanes and root/iso cards must not move.
    let root_id = store.root_id.clone();
    view.update(vcx, |view, cx| view.toggle_expansion(&root_id, cx));
    let after = snapshot(&view, &mut vcx);
    assert_present(&after, &[&store.left, &store.right], "expanding root reveals neighbours");
    assert_stable(&before, &after, "grouped lanes: expanding root");

    let left = store.left.clone();
    view.update(vcx, |view, cx| view.toggle_expansion(&left, cx));
    let after2 = snapshot(&view, &mut vcx);
    assert_present(&after2, &[&store.lc1, &store.lc2, &store.right], "expanding left");
    assert_stable(&after, &after2, "grouped lanes: expanding left");

    // Collapse back: remaining cards and still-non-empty lanes stay fixed.
    let left = store.left.clone();
    view.update(vcx, |view, cx| view.toggle_expansion(&left, cx));
    let after3 = snapshot(&view, &mut vcx);
    assert_absent(&after3, &[&store.lc1, &store.lc2], "collapsing left hides its children");
    assert_remaining_stable(&after2, &after3, "grouped lanes: collapsing left");
}

// ---- 3b. grouped clusters stability ----

#[gpui::test]
fn layout_stability_grouped_clusters_expand_collapse_keeps_existing_cards_and_lanes_fixed(
    cx: &mut gpui::TestAppContext,
) {
    let (store, captured, mut vcx) = mount_branch(cx);
    let view = captured.borrow().clone().expect("capture AppView");
    set_view_mode(&view, &mut vcx, true, GroupLayout::Clusters);

    let before = snapshot(&view, &mut vcx);
    assert_present(&before, &[&store.root_id, &store.iso], "premise: collapsed roots");
    assert!(
        before.lanes.contains_key(&Some("alpha".to_string()))
            && before.lanes.contains_key(&Some("omega".to_string())),
        "premise: alpha and omega clusters exist initially: {:?}",
        before.lanes.keys().collect::<Vec<_>>()
    );

    let root_id = store.root_id.clone();
    view.update(vcx, |view, cx| view.toggle_expansion(&root_id, cx));
    let after = snapshot(&view, &mut vcx);
    assert_present(&after, &[&store.left, &store.right], "expanding root reveals neighbours");
    assert_stable(&before, &after, "grouped clusters: expanding root");

    let left = store.left.clone();
    view.update(vcx, |view, cx| view.toggle_expansion(&left, cx));
    let after2 = snapshot(&view, &mut vcx);
    assert_present(&after2, &[&store.lc1, &store.lc2, &store.right], "expanding left");
    assert_stable(&after, &after2, "grouped clusters: expanding left");

    let left = store.left.clone();
    view.update(vcx, |view, cx| view.toggle_expansion(&left, cx));
    let after3 = snapshot(&view, &mut vcx);
    assert_absent(&after3, &[&store.lc1, &store.lc2], "collapsing left hides its children");
    assert_remaining_stable(&after2, &after3, "grouped clusters: collapsing left");
}

// ---- 4. search reveal / clear stability ----

#[gpui::test]
fn layout_stability_search_reveal_and_clear_keeps_visible_cards_fixed(
    cx: &mut gpui::TestAppContext,
) {
    use gpui::test::TestWindowExt as _;
    let (store, captured, mut vcx) = mount_branch(cx);
    let view = captured.borrow().clone().expect("capture AppView");
    set_view_mode(&view, &mut vcx, false, GroupLayout::Lanes);

    // Expand root first (setup only; no stability claim about this step here —
    // test 1 covers it). Search then reveals the hidden leaf lc2.
    let root_id = store.root_id.clone();
    view.update(vcx, |view, cx| view.toggle_expansion(&root_id, cx));
    let before_search = snapshot(&view, &mut vcx);
    assert_absent(&before_search, &[&store.lc2], "premise: search leaf hidden before search");

    let lc2 = store.lc2.clone();
    view.update(vcx, |view, cx| {
        view.search.query = "searchtargetleaf".to_string();
        view.search.active = true;
        view.refresh_search_expansion(cx);
    });
    let during_search = snapshot(&view, &mut vcx);
    assert_present(&during_search, &[&lc2], "search reveals the hidden match");
    assert_stable(&before_search, &during_search, "search reveal");

    // Clear search with Escape (the user path through close_search): the leaf
    // re-hides, everything that was visible before the search keeps its rect.
    vcx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    vcx.update(|window, cx| window.press("escape", cx));
    let after_clear = snapshot(&view, &mut vcx);
    assert_absent(&after_clear, &[&store.lc2], "clearing search re-hides the unselected match");
    assert_remaining_stable(&during_search, &after_clear, "search clear");
    assert_stable(&before_search, &after_clear, "search reveal+clear round trip");
}

// ---- expand-all / collapse-all are visibility changes too ----

#[gpui::test]
fn layout_stability_expand_all_collapse_all_keep_roots_fixed(cx: &mut gpui::TestAppContext) {
    let (store, captured, mut vcx) = mount_branch(cx);
    let view = captured.borrow().clone().expect("capture AppView");
    set_view_mode(&view, &mut vcx, false, GroupLayout::Lanes);

    let before = snapshot(&view, &mut vcx);
    assert_present(&before, &[&store.root_id, &store.iso], "premise: collapsed roots");

    view.update(vcx, |view, cx| view.expand_all(cx));
    let expanded = snapshot(&view, &mut vcx);
    assert_present(
        &expanded,
        &[&store.left, &store.right, &store.lc1, &store.lc2, &store.rc1, &store.rc2],
        "expand_all reveals everything",
    );
    assert_stable(&before, &expanded, "expand_all");

    view.update(vcx, |view, cx| view.collapse_all(cx));
    let collapsed = snapshot(&view, &mut vcx);
    assert_present(&collapsed, &[&store.root_id, &store.iso], "collapse_all back to roots");
    assert_absent(&collapsed, &[&store.left, &store.lc1, &store.rc2], "collapse_all hides the rest");
    assert_remaining_stable(&expanded, &collapsed, "collapse_all");
}

// ---- diff enter/leave: visibility overlay must not move existing cards ----
// Entering diff today does not change the effective visible set (diff respects
// expansion), so this is a guard: the enter/leave round trip — including the
// model switch in close_diff — must leave every card where it was. If a future
// diff projection changes which cards are visible, the same no-move rule applies.

#[gpui::test]
fn layout_stability_diff_enter_leave_keeps_visible_cards_fixed(cx: &mut gpui::TestAppContext) {
    let (store, captured, mut vcx) = mount_branch(cx);
    let view = captured.borrow().clone().expect("capture AppView");
    set_view_mode(&view, &mut vcx, false, GroupLayout::Lanes);
    let root_id = store.root_id.clone();
    view.update(vcx, |view, cx| view.toggle_expansion(&root_id, cx));
    let before = snapshot(&view, &mut vcx);
    assert_present(&before, &[&store.root_id, &store.left, &store.right, &store.iso], "premise");

    view.update(vcx, |view, cx| view.toggle_diff(cx));
    let in_diff = snapshot(&view, &mut vcx);
    assert_remaining_stable(&before, &in_diff, "entering diff mode");

    view.update(vcx, |view, cx| view.close_diff(cx));
    let after = snapshot(&view, &mut vcx);
    assert_remaining_stable(&in_diff, &after, "leaving diff mode");
    assert_present(&after, &[&store.root_id, &store.left, &store.right, &store.iso], "back to normal view");
}

// ---- 5. explicit arrangement changes still recalculate (guard: passes today) ----

#[gpui::test]
fn layout_stability_explicit_arrangement_toggles_still_rebuild(cx: &mut gpui::TestAppContext) {
    let (store, captured, mut vcx) = mount_branch(cx);
    let view = captured.borrow().clone().expect("capture AppView");
    set_view_mode(&view, &mut vcx, false, GroupLayout::Lanes);
    view.update(vcx, |view, cx| view.expand_all(cx));
    let flow = snapshot(&view, &mut vcx);
    assert_present(&flow, &[&store.k_root_left], "premise: connectors shown in flow");

    // Hide-connectors toggle is an arrangement change: connector cards go
    // away, condensed decision cards remain (positions may be recomputed).
    view.update(vcx, |view, cx| view.toggle_hide_connectors(cx));
    let hidden = snapshot(&view, &mut vcx);
    assert_absent(&hidden, &[&store.k_root_left, &store.k_left_lc1], "hide connectors drops connector cards");
    assert_present(&hidden, &[&store.root_id, &store.left, &store.lc1], "decisions remain");
    view.update(vcx, |view, cx| view.toggle_hide_connectors(cx));
    let shown = snapshot(&view, &mut vcx);
    assert_present(&shown, &[&store.k_root_left], "showing connectors restores them");

    // Group-mode / layout-mode toggles still rebuild in the new arrangement.
    view.update(vcx, |view, cx| view.toggle_group_by_type(cx));
    let lanes = snapshot(&view, &mut vcx);
    assert!(
        lanes.lanes.contains_key(&Some("beta".to_string())),
        "grouped lanes must appear after toggling group-by-type: {:?}",
        lanes.lanes.keys().collect::<Vec<_>>()
    );
    view.update(vcx, |view, cx| view.set_group_layout(GroupLayout::Clusters, cx));
    let clusters = snapshot(&view, &mut vcx);
    assert_present(&clusters, &[&store.root_id, &store.lc1], "clusters still draw the visible graph");

    // Manual drag (position override) + reset: reset restores automatic
    // placement, i.e. these arrangement changes may move cards.
    set_view_mode(&view, &mut vcx, false, GroupLayout::Lanes);
    let root_id = store.root_id.clone();
    view.update(vcx, |view, _| {
        view.positions.insert(root_id.clone(), (9999., 9999.));
        view.rebuild_layout();
    });
    let dragged = snapshot(&view, &mut vcx);
    let dragged_centre = dragged.cards[&store.root_id].centre();
    assert_eq!(
        dragged_centre,
        (9999., 9999.),
        "manual position override must be honoured in flow mode"
    );
    view.update(vcx, |view, cx| view.reset_positions(cx));
    let reset = snapshot(&view, &mut vcx);
    let reset_centre = reset.cards[&store.root_id].centre();
    assert!(
        reset_centre != (9999., 9999.),
        "reset_positions must drop the manual override and restore automatic placement, centre={reset_centre:?}"
    );
}

// ---- 6. model-signature changes invalidate the cached arrangement ----
// The cache is only sound if its key covers every layout-relevant model fact.
// A reload that changes a node's kind_type or an edge's cycle flag (with no
// visibility/mode change at all) must recompute the arrangement, not filter
// the stale one. Mutating the model directly simulates such a reload.

#[gpui::test]
fn layout_stability_model_signature_change_recomputes_arrangement(cx: &mut gpui::TestAppContext) {
    let (store, captured, mut vcx) = mount_branch(cx);
    let view = captured.borrow().clone().expect("capture AppView");
    set_view_mode(&view, &mut vcx, false, GroupLayout::Lanes);
    let root_id = store.root_id.clone();
    view.update(vcx, |view, cx| view.toggle_expansion(&root_id, cx));

    // Premise: the root -> connector edge is a plain forward edge.
    let (from, to) = (store.root_id.clone(), store.k_root_left.clone());
    let edge_state = |view: &gpui::Entity<crate::view::AppView>, vcx: &mut gpui::VisualTestContext| {
        view.read_with(vcx, |view: &crate::view::AppView, _| {
            let geom = view
                .layout
                .as_ref()
                .expect("layout")
                .edges
                .iter()
                .find(|edge| edge.from == from && edge.to == to)
                .expect("root->connector edge must be drawn");
            (geom.back, geom.flags.cycle)
        })
    };
    assert_eq!(edge_state(&view, &mut vcx), (false, false), "premise: forward edge");

    // Reload-style change: the edge becomes a cycle edge. Arrangement key
    // must miss (edge flags are part of it) and the edge must reroute back.
    let (from, to) = (store.root_id.clone(), store.k_root_left.clone());
    view.update(vcx, |view, _| {
        let model = view.model.as_mut().expect("model");
        let edge = model
            .edges
            .iter_mut()
            .find(|edge| edge.from == from && edge.to == to)
            .expect("edge in model");
        edge.cycle = true;
        view.rebuild_layout();
    });
    assert_eq!(
        edge_state(&view, &mut vcx),
        (true, true),
        "edge cycle-flag change must invalidate the cached arrangement"
    );

    // Reload-style change: a visible node's kind_type changes beta -> omega.
    // In grouped lanes it must move to the omega lane, not stay in beta.
    set_view_mode(&view, &mut vcx, true, GroupLayout::Lanes);
    let left = store.left.clone();
    let lane_key_of_left = |view: &gpui::Entity<crate::view::AppView>,
                            vcx: &mut gpui::VisualTestContext| {
        view.read_with(vcx, |view: &crate::view::AppView, _| {
            view.layout
                .as_ref()
                .expect("layout")
                .lanes
                .iter()
                .find(|lane| lane.members.iter().any(|member| member == &left))
                .unwrap_or_else(|| panic!("no lane contains left: {:#?}", view.layout))
                .kind_type
                .clone()
        })
    };
    assert_eq!(
        lane_key_of_left(&view, &mut vcx),
        Some("beta".to_string()),
        "premise: left starts in the beta lane"
    );
    let left = store.left.clone();
    view.update(vcx, |view, _| {
        let model = view.model.as_mut().expect("model");
        model
            .nodes
            .get_mut(&left)
            .expect("left node")
            .kind_type = "omega".to_string();
        view.rebuild_layout();
    });
    assert_eq!(
        lane_key_of_left(&view, &mut vcx),
        Some("omega".to_string()),
        "kind_type change must invalidate the cached arrangement and regroup the card"
    );
}

