//! RED regression tests for five reported bugs in the expandable decision
//! graph. Each test encodes the desired (user-specified) behavior and fails
//! on the pre-fix code:
//! 1. search clear re-hides/deselects the selected match
//! 2. `+`/`-` affordance small, faint, left-side
//! 3. (no test here — see report: not reproducible in pure/layout probes)
//! 4. diff mode forces the full graph visible
//! 5. flow-layout condensed arrows cross unrelated cards when a condensed
//!    edge spans multiple ranks (partial expansion + hidden connectors)

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::sync::atomic::{AtomicUsize, Ordering};

use deccy::record::Kind;

use crate::expansion::{effective_visible_nodes, visible_nodes, ExpansionState};
use crate::layout::{layout_by_type_with_visible, layout_visible_with};
use crate::model::{Badness, Counts, End, Ghost, VisEdge, VisNode};

// ---- synthetic model helpers (mirroring expansion_tests.rs style) ----

fn decision(id: &str, kind_type: &str) -> VisNode {
    VisNode {
        id: id.to_string(),
        short: id.to_string(),
        kind: Kind::Decision,
        kind_type: kind_type.to_string(),
        title: format!("Decision {id}"),
        digest: "0".repeat(64),
        rationale: None,
        claims: Vec::new(),
        head: Vec::new(),
        tail: Vec::new(),
        bad: Badness::default(),
        findings: Vec::new(),
    }
}

fn connector(id: &str, kind_type: &str) -> VisNode {
    let mut node = decision(id, kind_type);
    node.kind = Kind::Connector;
    node
}

fn edge(from: &str, to: &str) -> VisEdge {
    VisEdge {
        from: from.to_string(),
        to: to.to_string(),
        ends: vec![End::Head],
        stale: false,
        unpinned: false,
        cycle: false,
        dangling: false,
    }
}

#[allow(dead_code)]
fn ghost(id: &str) -> Ghost {
    Ghost {
        id: id.to_string(),
        short: id.to_string(),
        pinned_by: Vec::new(),
    }
}

fn model(nodes: Vec<VisNode>, edges: Vec<VisEdge>, ghosts: Vec<Ghost>) -> crate::model::Model {
    let mut order: Vec<String> = nodes.iter().map(|node| node.id.clone()).collect();
    order.sort();
    crate::model::Model {
        root: std::path::PathBuf::from("/unused"),
        vcs: deccy::vcs::Backend::None,
        nodes: nodes.into_iter().map(|node| (node.id.clone(), node)).collect(),
        order,
        edges,
        ghosts: ghosts.into_iter().map(|g| (g.id.clone(), g)).collect(),
        findings: Vec::new(),
        counts: Counts::default(),
        conflicts: crate::conflicts::ConflictState::NoVcs,
    }
}

fn set(items: &[&str]) -> BTreeSet<String> {
    items.iter().map(|item| item.to_string()).collect()
}

fn expanded(model: &crate::model::Model, ids: &[&str]) -> ExpansionState {
    let mut state = ExpansionState::new();
    for id in ids {
        assert!(state.expand(model, id), "setup: {id} should be expandable");
    }
    state
}

/// a -> k1 -> b -> k2 -> c, plus isolated root d. Roots a, d.
fn chain_model() -> crate::model::Model {
    model(
        vec![
            decision("a", "text"),
            decision("b", "text"),
            decision("c", "text"),
            decision("d", "text"),
            connector("k1", "non-contradiction"),
            connector("k2", "non-contradiction"),
        ],
        vec![
            edge("a", "k1"),
            edge("k1", "b"),
            edge("b", "k2"),
            edge("k2", "c"),
        ],
        vec![],
    )
}

// ---- Bug 4: diff mode must respect expansion (not force all visible) ----

#[test]
fn expansion_regression_diff_mode_respects_collapsed_expansion() {
    let m = chain_model();
    let collapsed = ExpansionState::new();
    assert_eq!(
        effective_visible_nodes(&m, &collapsed, false, true),
        visible_nodes(&m, &collapsed, false),
        "diff with nothing expanded must show only the roots, not the full graph"
    );
    assert_eq!(
        effective_visible_nodes(&m, &collapsed, true, true),
        visible_nodes(&m, &collapsed, true),
        "diff + hide_connectors with nothing expanded must stay collapsed"
    );
}

#[test]
fn expansion_regression_diff_mode_respects_partial_expansion() {
    let m = chain_model();
    let partial = expanded(&m, &["a"]);
    let expected = visible_nodes(&m, &partial, false);
    assert_eq!(expected, set(&["a", "b", "d", "k1"]), "premise");
    assert_eq!(
        effective_visible_nodes(&m, &partial, false, true),
        expected,
        "diff must keep the partial expansion (c/k2 stay hidden) instead of expanding all"
    );
    assert_eq!(
        effective_visible_nodes(&m, &partial, true, true),
        visible_nodes(&m, &partial, true),
    );
    // And the flow layout driven by the diff-effective set draws no hidden cards.
    let visible = effective_visible_nodes(&m, &partial, true, true);
    let layout = layout_visible_with(&m, &BTreeMap::new(), true, &visible);
    let cards: BTreeSet<String> = layout.cards.iter().map(|c| c.id.clone()).collect();
    assert_eq!(cards, set(&["a", "b", "d"]), "diff flow layout must not draw hidden c");
}

// ---- Bug 5: condensed flow arrows must not cross unrelated cards ----

fn bezier(p0: (f32, f32), p1: (f32, f32), p2: (f32, f32), p3: (f32, f32), t: f32) -> (f32, f32) {
    let u = 1. - t;
    (
        u * u * u * p0.0 + 3. * u * u * t * p1.0 + 3. * u * t * t * p2.0 + t * t * t * p3.0,
        u * u * u * p0.1 + 3. * u * u * t * p1.1 + 3. * u * t * t * p2.1 + t * t * t * p3.1,
    )
}

#[test]
fn expansion_regression_condensed_flow_arrow_skips_over_intermediate_card() {
    // a -> b -> c chain PLUS a direct shortcut link a -> c (both through
    // connectors). Expanding root a reveals b and c; with connectors hidden
    // the condensed a->c arrow spans ranks 0..2 while b sits in rank 1 in
    // the same column. The arrow must not stab through b's card.
    let m = model(
        vec![
            decision("a", "text"),
            decision("b", "text"),
            decision("c", "text"),
            connector("kab", "x"),
            connector("kbc", "x"),
            connector("kac", "x"),
        ],
        vec![
            edge("a", "kab"),
            edge("kab", "b"),
            edge("b", "kbc"),
            edge("kbc", "c"),
            edge("a", "kac"),
            edge("kac", "c"),
        ],
        vec![],
    );
    let state = expanded(&m, &["a"]);
    let visible = visible_nodes(&m, &state, true);
    assert_eq!(visible, set(&["a", "b", "c"]));

    let layout = layout_visible_with(&m, &BTreeMap::new(), true, &visible);
    // Routing must be deterministic: the same inputs reroute identically.
    let rerun = layout_visible_with(&m, &BTreeMap::new(), true, &visible);
    assert_eq!(rerun.edges, layout.edges, "condensed reroute must be deterministic");
    assert_eq!(rerun.cards, layout.cards, "layout must be deterministic");
    let b_card = layout
        .cards
        .iter()
        .find(|card| card.id == "b")
        .expect("b card must be drawn");
    let ac = layout
        .edges
        .iter()
        .find(|e| e.from == "a" && e.to == "c")
        .expect("condensed a->c arrow must exist");
    for point in [ac.c1, ac.c2] {
        assert!(
            !(point.0 > b_card.rect.x
                && point.0 < b_card.rect.right()
                && point.1 > b_card.rect.y
                && point.1 < b_card.rect.bottom()),
            "a->c control point {point:?} lies inside unrelated card b {:?}; \
             the condensed arrow is routed through b",
            b_card.rect
        );
    }
    for step in 1..20 {
        let t = step as f32 / 20.;
        let p = bezier(ac.start, ac.c1, ac.c2, ac.end, t);
        assert!(
            !(p.0 > b_card.rect.x
                && p.0 < b_card.rect.right()
                && p.1 > b_card.rect.y
                && p.1 < b_card.rect.bottom()),
            "a->c arrow at t={t} passes through unrelated card b at {p:?}; \
             start={:?} c1={:?} c2={:?} end={:?}",
            ac.start,
            ac.c1,
            ac.c2,
            ac.end
        );
    }

    // Grouped lanes already route orthogonally around cards; pin that the
    // same scenario stays clean there (control: flow is the broken path).
    let grouped = layout_by_type_with_visible(&m, true, &visible);
    let grouped_b = grouped
        .cards
        .iter()
        .find(|card| card.id == "b")
        .expect("grouped b card");
    let grouped_ac = grouped
        .edges
        .iter()
        .find(|e| e.from == "a" && e.to == "c")
        .expect("grouped condensed a->c arrow");
    for window in grouped_ac.path.windows(2) {
        let (p, q) = (window[0], window[1]);
        let crosses = if (p.1 - q.1).abs() < 0.01 {
            p.1 > grouped_b.rect.y
                && p.1 < grouped_b.rect.bottom()
                && p.0.min(q.0).max(grouped_b.rect.x) < p.0.max(q.0).min(grouped_b.rect.right())
        } else if (p.0 - q.0).abs() < 0.01 {
            p.0 > grouped_b.rect.x
                && p.0 < grouped_b.rect.right()
                && p.1.min(q.1).max(grouped_b.rect.y) < p.1.max(q.1).min(grouped_b.rect.bottom())
        } else {
            false
        };
        assert!(
            !crosses,
            "grouped a->c segment {p:?}->{q:?} must not cross card b"
        );
    }
}

// ---- Bug 2: +/- affordance right-side, larger, high contrast ----

fn graph_pane_production() -> String {
    let source = fs::read_to_string(format!(
        "{}/src/graph_pane.rs",
        env!("CARGO_MANIFEST_DIR")
    ))
    .expect("read graph_pane.rs");
    source
        .split("\n#[cfg(test)]")
        .next()
        .expect("graph_pane production source")
        .to_string()
}

#[test]
fn expansion_regression_expand_toggle_is_right_side_large_and_high_contrast() {
    let graph = graph_pane_production();
    let toggle_at = graph
        .find("expand-toggle:")
        .expect("expand affordance must exist in graph_pane production code");
    // The toggle's own div: from its id to the glyph child + a little after.
    let seg_start = toggle_at.saturating_sub(120);
    let seg_end = (toggle_at + 900).min(graph.len());
    let seg = &graph[seg_start..seg_end];
    let toggle_div_end = seg.find(".child(sign").unwrap_or(seg.len());
    let toggle_div = &seg[..(toggle_div_end + 40).min(seg.len())];

    // Right side of the card: right-aligned within the card's top row (or an
    // absolutely-positioned right-anchored chip). Search from the top-row
    // construction through the toggle div.
    let top_row_at = graph[..toggle_at]
        .rfind("let mut top =")
        .expect("card top row construction");
    let row_context = &graph[top_row_at..seg_end];
    assert!(
        row_context.contains("ml_auto")
            || row_context.contains("justify_between")
            || row_context.contains("justify_end")
            || toggle_div.contains(".right(px"),
        "+/- affordance must sit on the right side of the card (margin/space-between \
         right alignment or a right-anchored chip); row context: {row_context:.600}"
    );

    // Larger hit area and glyph: at least ~24px hit box (scaled) and a
    // TEXT_LARGE-class glyph, versus the current 16px box with SMALL text.
    let big_hit = ["scale(20.", "scale(22.", "scale(24.", "scale(26.", "scale(28.", "scale(32."]
        .iter()
        .any(|needle| toggle_div.contains(needle));
    assert!(
        big_hit,
        "+/- hit area must be larger than the current 16px box: {toggle_div:.400}"
    );
    assert!(
        toggle_div.contains("TEXT_LARGE") || toggle_div.contains("scale(16."),
        "+/- glyph must be larger than TEXT_SMALL: {toggle_div:.400}"
    );

    // Contrast: a filled chip background plus a high-contrast glyph colour
    // (TEXT/ACCENT or the per-card contrast colour), never the faint MUTED
    // text on the card face (which vanishes on custom-coloured cards).
    assert!(
        !toggle_div.contains(".text_color(*theme::MUTED)"),
        "+/- glyph must not be faint MUTED text: {toggle_div:.400}"
    );
    assert!(
        toggle_div.contains(".bg("),
        "+/- affordance needs its own background chip for contrast on custom-coloured cards: {toggle_div:.400}"
    );
    assert!(
        toggle_div.contains("theme::TEXT")
            || toggle_div.contains("theme::ACCENT")
            || toggle_div.contains("contrast"),
        "+/- glyph colour must be high-contrast (TEXT/ACCENT/per-card contrast): {toggle_div:.400}"
    );
}

// ---- Bug 1: clearing search must keep the selected node visible ----

static NEXT_ROOT: AtomicUsize = AtomicUsize::new(0);

struct TwoChainStore {
    root: std::path::PathBuf,
    // chain 1: b -> conn -> a   (a title AlphaTarget)
    a: String,
    b: String,
    // chain 2: f -> conn2 -> e  (e title AlphaOther)
    e: String,
    f: String,
}

impl TwoChainStore {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!(
            "deccy-gui-expansion-regression-{}-{}",
            std::process::id(),
            NEXT_ROOT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join(".deccy/nodes")).expect("nodes dir");
        let zero = "0".repeat(64);
        let write = |id: &str, kind: &str, title: &str, ty: &str, extra: &str| {
            fs::write(
                root.join(".deccy/nodes").join(format!("{id}.json")),
                format!(
                    "{{\"claims\":{{}},\"id\":\"{id}\",\"kind\":\"{kind}\",\"rationale\":null,\"title\":\"{title}\",\"type\":\"{ty}\"{extra}}}\n"
                ),
            )
            .expect("write node fixture");
        };
        let (a, b, e, f) = (
            "x".repeat(32),
            "y".repeat(32),
            "n".repeat(32),
            "m".repeat(32),
        );
        let (conn, conn2) = ("w".repeat(32), "v".repeat(32));
        write(&a, "decision", "AlphaTarget", "text", "");
        write(&b, "decision", "RootOne", "text", "");
        write(&e, "decision", "AlphaOther", "text", "");
        write(&f, "decision", "RootTwo", "text", "");
        write(
            &conn,
            "connector",
            "CheckOne",
            "non-contradiction",
            &format!(
                ",\"head\":[{{\"at\":\"{zero}\",\"id\":\"{a}\"}}],\"tail\":[{{\"at\":\"{zero}\",\"id\":\"{b}\"}}]"
            ),
        );
        write(
            &conn2,
            "connector",
            "CheckTwo",
            "non-contradiction",
            &format!(
                ",\"head\":[{{\"at\":\"{zero}\",\"id\":\"{e}\"}}],\"tail\":[{{\"at\":\"{zero}\",\"id\":\"{f}\"}}]"
            ),
        );
        Self { root, a, b, e, f }
    }
}

impl Drop for TwoChainStore {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

#[gpui::test]
fn expansion_regression_search_clear_keeps_selected_match_visible(cx: &mut gpui::TestAppContext) {
    use gpui::AppContext as _;
    use std::cell::RefCell;
    use std::rc::Rc;

    cx.update(|cx| {
        gpui::init(cx);
        crate::theme::install(cx);
    });
    let store = TwoChainStore::new();
    let root = store.root.clone();
    let captured = Rc::new(RefCell::new(None));
    let capture = captured.clone();
    let (_, mut vcx) = cx.add_window_view(move |window, cx| {
        let view = cx.new(|cx| crate::view::AppView::new(root, None, window, cx));
        *capture.borrow_mut() = Some(view.clone());
        gpui::component::Root::new(view, window, cx)
    });
    let view = captured.borrow().clone().expect("capture AppView");

    // Search "alpha": matches a (AlphaTarget) and e (AlphaOther), both hidden
    // conclusions behind roots b and f. Cycling selects one of them.
    view.update(vcx, |view, cx| {
        view.search.query = "alpha".to_string();
        view.search.active = true;
        view.refresh_search_expansion(cx);
        let target = crate::panels::search_matches(
            view.model.as_ref().expect("fixture model"),
            "alpha",
        )
        .into_iter()
        .next()
        .expect("alpha must match");
        view.select(target, cx);
    });
    let selected = view.read_with(vcx, |view: &crate::view::AppView, _| {
        view.selected.clone()
    });
    let selected = selected.unwrap_or_else(|| panic!("premise: search must select a hidden match"));
    assert!(
        selected == store.a || selected == store.e,
        "premise: selected must be a search match, got {selected}"
    );
    let (other, parent) = if selected == store.a {
        (store.e.clone(), store.b.clone())
    } else {
        (store.a.clone(), store.f.clone())
    };
    // User explicitly expands the selected match while searching; that flag
    // must survive the clear too (it reveals the match's own neighbours).
    view.update(vcx, |view, cx| {
        view.toggle_expansion(&selected, cx);
    });
    vcx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });

    // Clear search (Escape -> close_search).
    use gpui::test::TestWindowExt as _;
    vcx.update(|window, cx| window.press("escape", cx));

    view.read_with(vcx, |view: &crate::view::AppView, _| {
        assert_eq!(
            view.selected.as_deref(),
            Some(selected.as_str()),
            "clearing search must keep the selected node selected, not re-hide and drop it"
        );
        assert!(
            view.visible_order().contains(&selected),
            "selected node must remain in the visible order after search clears: {:?}",
            view.visible_order()
        );
        let cards: BTreeSet<String> = view
            .layout
            .as_ref()
            .expect("layout after clear")
            .cards
            .iter()
            .map(|card| card.id.clone())
            .collect();
        assert!(
            cards.contains(&selected),
            "selected node must remain laid out after search clears; cards={cards:?}"
        );
        assert!(
            view.expansion.is_expanded(&selected),
            "the selected node's own expansion (made during search) must be kept"
        );
        assert!(
            view.expansion.is_expanded(&parent),
            "the reveal path to the selected node must be preserved after clear"
        );
        assert!(
            !view.visible_order().contains(&other),
            "unrelated search-only reveals must still restore (other match stays hidden): {:?}",
            view.visible_order()
        );
    });
}

/// Bug 4 corollary: in diff mode a ghost (the stand-in for a removed card)
/// linked from a collapsed decision does not appear; expanding that decision
/// reveals it. Removed cards not reachable under the current expansion stay
/// hidden in diff, exactly as in the normal view.
#[test]
fn expansion_regression_diff_ghost_hidden_until_decision_expanded() {
    let m = model(
        vec![decision("a", "text"), connector("k1", "x")],
        vec![edge("a", "k1"), edge("k1", "g1")],
        vec![ghost("g1")],
    );
    let collapsed = ExpansionState::new();
    assert_eq!(
        effective_visible_nodes(&m, &collapsed, true, true),
        set(&["a"]),
        "diff must not surface the unreachable ghost/removed card"
    );
    assert_eq!(
        effective_visible_nodes(&m, &collapsed, false, true),
        set(&["a"]),
        "same with connectors shown: the ghost stays hidden while collapsed"
    );
    let open = expanded(&m, &["a"]);
    assert_eq!(
        effective_visible_nodes(&m, &open, true, true),
        set(&["a", "g1"]),
        "expanding the linked decision reveals the ghost in diff too"
    );
    assert_eq!(
        effective_visible_nodes(&m, &open, false, true),
        visible_nodes(&m, &open, false),
        "diff equals the normal visible set under the same expansion"
    );
}

#[gpui::test]
fn expansion_regression_search_clear_keeps_root_selection(cx: &mut gpui::TestAppContext) {
    use gpui::AppContext as _;
    use std::cell::RefCell;
    use std::rc::Rc;

    cx.update(|cx| {
        gpui::init(cx);
        crate::theme::install(cx);
    });
    let store = TwoChainStore::new();
    let root = store.root.clone();
    let captured = Rc::new(RefCell::new(None));
    let capture = captured.clone();
    let (_, mut vcx) = cx.add_window_view(move |window, cx| {
        let view = cx.new(|cx| crate::view::AppView::new(root, None, window, cx));
        *capture.borrow_mut() = Some(view.clone());
        gpui::component::Root::new(view, window, cx)
    });
    let view = captured.borrow().clone().expect("capture AppView");

    // Select a root (always visible), search for something else, clear: the
    // root selection must be untouched.
    view.update(vcx, |view, cx| {
        view.select(store.b.clone(), cx);
        view.search.query = "alpha".to_string();
        view.search.active = true;
        view.refresh_search_expansion(cx);
    });
    vcx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    use gpui::test::TestWindowExt as _;
    vcx.update(|window, cx| window.press("escape", cx));

    view.read_with(vcx, |view: &crate::view::AppView, _| {
        assert_eq!(
            view.selected.as_deref(),
            Some(store.b.as_str()),
            "clearing search must not disturb an already-visible root selection"
        );
        assert!(view.visible_order().contains(&store.b));
    });
}

// ---- Bug 3: manual expansion changes during search must accumulate ----

fn mount_two_chain<'a>(
    cx: &'a mut gpui::TestAppContext,
) -> (
    TwoChainStore,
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
    let store = TwoChainStore::new();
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

#[gpui::test]
fn expansion_regression_manual_expand_during_search_survives_refresh_and_clear(
    cx: &mut gpui::TestAppContext,
) {
    use gpui::test::TestWindowExt as _;
    let (store, captured, vcx) = mount_two_chain(cx);
    let view = captured.borrow().clone().expect("capture AppView");

    // Search for root b itself, then manually expand b during the search.
    view.update(vcx, |view, cx| {
        view.select(store.b.clone(), cx);
        view.search.query = "rootone".to_string();
        view.search.active = true;
        view.refresh_search_expansion(cx);
        view.toggle_expansion(&store.b.clone(), cx);
        // A later query refresh recomputes expansion from the pre-search
        // state; the manual expand must have been mirrored there.
        view.search.query = "alphaother".to_string();
        view.refresh_search_expansion(cx);
    });
    view.read_with(vcx, |view: &crate::view::AppView, _| {
        assert!(
            view.expansion.is_expanded(&store.b),
            "manual expansion during search must survive a query refresh"
        );
        assert!(
            view.visible_order().contains(&store.a),
            "a (not a match for the new query) stays revealed by the surviving manual expansion"
        );
        assert!(
            view.visible_order().contains(&store.e),
            "the new query's match is revealed"
        );
    });
    vcx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    vcx.update(|window, cx| window.press("escape", cx));
    view.read_with(vcx, |view: &crate::view::AppView, _| {
        assert_eq!(view.selected.as_deref(), Some(store.b.as_str()));
        assert!(
            view.expansion.is_expanded(&store.b),
            "the manual expansion accumulates into the restored state on clear"
        );
        assert!(view.visible_order().contains(&store.a));
        assert!(
            !view.visible_order().contains(&store.e),
            "unrelated search-only reveals still restore on clear"
        );
    });
}

#[gpui::test]
fn expansion_regression_manual_collapse_during_search_survives_refresh(
    cx: &mut gpui::TestAppContext,
) {
    use gpui::test::TestWindowExt as _;
    let (store, captured, vcx) = mount_two_chain(cx);
    let view = captured.borrow().clone().expect("capture AppView");

    // Pre-search: a's own expansion flag is set (even though a is hidden).
    view.update(vcx, |view, cx| {
        view.toggle_expansion(&store.a.clone(), cx);
        view.search.query = "alpha".to_string();
        view.search.active = true;
        view.refresh_search_expansion(cx);
    });
    view.read_with(vcx, |view: &crate::view::AppView, _| {
        assert!(
            view.expansion.is_expanded(&store.a),
            "premise: the pre-search expansion flag is carried into the search expansion"
        );
    });
    // Manually collapse a during search, then refresh with a new query: the
    // collapse must have been mirrored onto the pre-search state.
    view.update(vcx, |view, cx| {
        view.toggle_expansion(&store.a.clone(), cx);
        view.search.query = "alphatarget".to_string();
        view.refresh_search_expansion(cx);
    });
    view.read_with(vcx, |view: &crate::view::AppView, _| {
        assert!(
            !view.expansion.is_expanded(&store.a),
            "manual collapse during search must survive a query refresh"
        );
        assert!(
            view.visible_order().contains(&store.a),
            "a is still revealed as a match via its parent b"
        );
    });
    vcx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    vcx.update(|window, cx| window.press("escape", cx));
    view.read_with(vcx, |view: &crate::view::AppView, _| {
        assert!(
            !view.expansion.is_expanded(&store.a),
            "the manual collapse also survives the clear (nothing re-expands a)"
        );
        assert!(
            !view.visible_order().contains(&store.a),
            "with no selection to preserve, a re-hides on clear"
        );
    });
}

// ---- Bug 2 (behavioral): clicking the +/- chip toggles without selecting ----

#[gpui::test]
fn expansion_regression_toggle_click_expands_without_selecting_or_dragging(
    cx: &mut gpui::TestAppContext,
) {
    use gpui::test::TestWindowExt as _;
    let (store, captured, vcx) = mount_two_chain(cx);
    let view = captured.borrow().clone().expect("capture AppView");

    view.update(vcx, |view, cx| {
        view.select(store.f.clone(), cx);
        // Keep the chip of root b clear of the right-hand panels overlay.
        view.viewport.zoom = 0.8;
        view.viewport.pan = (40., 10.);
    });
    vcx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    // The chip centre in window coordinates: card's top-right, inset by the
    // card padding (scale(6, zoom)) plus half the 24px scaled chip.
    let b_id = store.b.clone();
    let (chip_x, chip_y) = vcx.update(|_, app| {
        view.read_with(app, |view: &crate::view::AppView, _| {
            let pane = view.graph_pane_bounds.expect("pane bounds measured");
            let card = view
                .layout
                .as_ref()
                .and_then(|layout| layout.cards.iter().find(|card| card.id == b_id))
                .expect("card b laid out");
            let zoom = view.viewport.zoom;
            let (sx, sy) = view.viewport.screen((card.rect.x, card.rect.y));
            let inset = crate::theme::scale(18., zoom);
            (
                f32::from(pane.origin.x) + sx + card.rect.w * zoom - inset,
                f32::from(pane.origin.y) + sy + inset,
            )
        })
    });
    vcx.simulate_mouse_down(
        gpui::point(gpui::px(chip_x), gpui::px(chip_y)),
        gpui::MouseButton::Left,
        Default::default(),
    );
    vcx.simulate_mouse_up(
        gpui::point(gpui::px(chip_x), gpui::px(chip_y)),
        gpui::MouseButton::Left,
        Default::default(),
    );
    view.read_with(vcx, |view: &crate::view::AppView, _| {
        assert!(
            view.expansion.is_expanded(&store.b),
            "clicking the +/- chip must toggle expansion"
        );
        assert_eq!(
            view.selected.as_deref(),
            Some(store.f.as_str()),
            "the chip click must not select its card (propagation stopped)"
        );
        assert!(
            view.card_drag.is_none(),
            "the chip click must not start a card drag"
        );
        assert!(
            view.marquee.is_none(),
            "the chip click must not start a marquee"
        );
    });
}
