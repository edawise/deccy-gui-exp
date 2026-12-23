//! Centre pane: the graph canvas, its header, edges and cards.
//!
//! The graph is built once in fixed world coordinates inside a single world
//! container. Pan/zoom is a live transform (`live_offset` + `live_scale`) on
//! that container, so wheel/drag camera updates never re-run the view or
//! relayout text. Cards are memoized by id and the edges/lanes/ghosts/rings
//! shape is memoized on its world geometry key. Nothing here reads files or
//! runs processes: every input is already in [`AppState`].

use std::borrow::Cow;
use std::collections::hash_map::DefaultHasher;
use std::collections::{BTreeMap, BTreeSet};
use std::hash::{Hash, Hasher};
use std::rc::Rc;

use rune::tok::type_;
use rune::{
    col, el, memo, row, text, Color, Drag, El, Live, Phase, Shape, StrokeStyle, Tx, WheelEvent,
};

use crate::app_state::AppState;
use crate::diff_engine::Mark;
use crate::graph::{self, WorldGeometry, Viewport};
use crate::layout::{Card, EdgeFlags, Layout, Rect};
use crate::model::Model;

use super::theme::{Theme, DRAWER_HEADER_H, STATUS_H, TOOLBAR_H};
use super::widgets::badge;

const GRAPH_HEADER_H: f32 = 30.0;
const EDGE_WIDTH: f32 = 1.4;
const ARROW_SIZE: f32 = 9.0;

// Fixed world typography and card geometry. The world container's live scale
// scales the whole layer (Rune buckets live text at quarter-octave steps), so
// cards never need per-zoom font sizes or padding.
const CARD_PAD: f32 = 3.0;
const CARD_GAP: f32 = 2.0;
const CARD_RADIUS: f32 = 6.0;
const HEAD_GAP: f32 = 4.0;
const CHIP: f32 = 16.0;
const CARD_BORDER: f32 = 1.0;
const SELECTED_BORDER: f32 = 1.5;

/// The centre column: a small graph header plus the card canvas or the
/// empty/error state.
pub fn centre(state: &AppState, cx: &mut rune::Cx<AppState>, t: &Theme) -> El {
    // The built-in editor replaces the centre graph while a buffer is open.
    if state.editor.open {
        return super::editor_pane::editor(state, cx, t);
    }
    // An open fact text diff fills the centre next, and the conflict
    // workspace replaces the graph while conflict mode is open.
    if let Some(viewer) = super::diff_pane::text_viewer(state, t) {
        return viewer;
    }
    if state.panels.conflict_mode {
        return super::conflict_pane::workspace(state, t);
    }
    let Some(layout) = &state.layout else {
        return empty_state(state, t);
    };
    let model = state.active_model();
    let visible = super::visible_ids(state);
    let pane = pane_size(state, cx);
    let viewport = state.camera_viewport(pane);
    // Keep the live camera bindings in sync on every view build (fit after a
    // pane resize/layout rebuild, reset, follow-focus, …).
    state.sync_camera_live(viewport);
    let header = row()
        .w_full()
        .h(GRAPH_HEADER_H)
        .px(10.0)
        .items_center()
        .gap(8.0)
        .fill(t.base.bg)
        .child(
            text("graph")
                .font(type_::SECTION)
                .color(t.base.text_secondary),
        )
        .child(badge(
            &format!("{} cards", layout.cards.len()),
            t.base.text_secondary,
            t,
        ))
        .child(badge(&format!("{} visible", visible.len()), t.accent, t))
        .child(el().grow(1.0))
        .child(
            el().h(24.0)
                .px(8.0)
                .radius(5.0)
                .center()
                .fill(t.raised)
                .on_press(move |s: &mut AppState| {
                    step_zoom(s, pane, 1.0 / 1.1);
                })
                .child(text("−").font(type_::LABEL).color(t.base.text)),
        )
        .child(
            text(format!("{:.0}%", viewport.zoom * 100.0))
                .font(type_::MONO_CAPTION)
                .color(t.base.text_secondary)
                .live_text(&state.graph.zoom_text),
        )
        .child(
            el().h(24.0)
                .px(8.0)
                .radius(5.0)
                .center()
                .fill(t.raised)
                .on_press(move |s: &mut AppState| {
                    step_zoom(s, pane, 1.1);
                })
                .child(text("+").font(type_::LABEL).color(t.base.text)),
        )
        .child(
            el().h(24.0)
                .px(8.0)
                .radius(5.0)
                .center()
                .fill(t.raised)
                .on_press(super::keys::fit_graph)
                .child(text("fit").font(type_::LABEL).color(t.base.text)),
        );

    col()
        .w_full()
        .h_full()
        .min_h(0.0)
        .fill(t.canvas)
        .child(header)
        .child(el().w_full().h(1.0).fill(t.border))
        .child(graph_canvas(state, layout, model, pane, t))
}

/// Canvas size in points. Prefers the rect the canvas reported last frame and
/// falls back to the shell's own geometry on the first frame, so a fitted view
/// is available immediately (and is identical once the measurement lands).
fn pane_size(state: &AppState, cx: &rune::Cx<AppState>) -> (f32, f32) {
    if let Some(size) = state.graph.pane_size {
        return (size.0.max(1.0), size.1.max(1.0));
    }
    let (window_w, window_h) = cx.window_size();
    let width = (window_w - state.panels.left_width - state.panels.right_width - 10.0).max(1.0);
    let drawer = 5.0
        + DRAWER_HEADER_H
        + if state.panels.drawer_open {
            state.panels.drawer_height
        } else {
            0.0
        };
    let height = (window_h - TOOLBAR_H - STATUS_H - 2.0 - drawer - GRAPH_HEADER_H - 1.0).max(1.0);
    (width, height)
}

/// Pane size inside handlers: the measured canvas size when available, else
/// the first-frame fallback captured by the view (pane size, not camera).
fn handler_pane(state: &AppState, fallback: (f32, f32)) -> (f32, f32) {
    state
        .graph
        .pane_size
        .map(|size| (size.0.max(1.0), size.1.max(1.0)))
        .unwrap_or_else(|| (fallback.0.max(1.0), fallback.1.max(1.0)))
}

/// Header +/-: step from the zoom actually displayed (the fitted view on the
/// first press), anchored at the pane centre, then pin the camera.
fn step_zoom(state: &mut AppState, pane: (f32, f32), factor: f32) {
    let pane = handler_pane(state, pane);
    let base = state.camera_viewport(pane);
    let floor = state
        .layout
        .as_ref()
        .map(|layout| Viewport::zoom_out_floor(&layout.bounds, pane))
        .unwrap_or(0.0);
    let mut viewport = base;
    viewport.zoom_at((pane.0 * 0.5, pane.1 * 0.5), factor, floor);
    if viewport == base {
        return;
    }
    state.set_camera(viewport);
}

fn graph_canvas(
    state: &AppState,
    layout: &Layout,
    model: Option<&Model>,
    pane: (f32, f32),
    t: &Theme,
) -> El {
    let highlighted = state.cached_selected_neighbourhood();
    let query = state.panels.search.trim().to_lowercase();
    let result = state.active_result();
    let marks: BTreeMap<&str, Mark> = result
        .map(|result| {
            result
                .marks
                .iter()
                .map(|(id, mark)| (id.as_str(), *mark))
                .collect()
        })
        .unwrap_or_default();
    let geom = world_geometry_for(state, layout);
    let origin = (layout.bounds.x, layout.bounds.y);

    let shape_version = shape_version(state, highlighted.as_deref(), &marks);
    let shape_el = memo("graph-world-shape", shape_version, || {
        let shape = world_shape(&geom, highlighted.as_deref(), &marks, result, t);
        el().absolute(0.0, 0.0)
            .origin(0.0, 0.0)
            .size(geom.width, geom.height)
            .shape(shape)
    });

    // One world container: fixed world coordinates, origin (0, 0), live camera
    // offset/scale. Cards, lanes, lane headers, ghosts, diff rings and the
    // edges shape are all its children in world-local coordinates.
    let mut world = el()
        .key("graph-world")
        .absolute(0.0, 0.0)
        .origin(0.0, 0.0)
        .size(geom.width, geom.height)
        .live_offset(&state.graph.cam_pan)
        .live_scale(&state.graph.cam_zoom)
        .child(shape_el);

    // Lane headers paint below the cards and take no presses.
    for lane in &layout.lanes {
        let rect = Rect {
            x: lane.header.x - origin.0,
            y: lane.header.y - origin.1,
            w: lane.header.w,
            h: lane.header.h,
        };
        let color = lane_color(t, lane.kind_type.as_deref());
        world = world.child(
            el().absolute(rect.x, rect.y)
                .size(rect.w.max(1.0), rect.h.max(1.0))
                .child(
                    text(format!("{} · {}", lane.label, lane.members.len()))
                        .font(type_::MONO_CAPTION)
                        .color(color),
                ),
        );
    }

    let history_stacks: BTreeMap<String, usize> = {
        let dag = state.history.dag();
        state
            .history
            .stack_counts(&dag)
            .iter()
            .filter(|(_, count)| **count >= 2)
            .map(|(node, count)| (node.clone(), *count))
            .collect()
    };
    let effective_expansion = state.effective_expansion();
    // Expandability is a graph-wide property: compute it once per view instead
    // of rebuilding adjacency for every card.
    let expandable_set: BTreeSet<String> = if state.diff.open {
        BTreeSet::new()
    } else {
        model
            .map(crate::expansion::expandable_decisions)
            .unwrap_or_default()
    };
    for card in &layout.cards {
        let matches = query.is_empty() || state.search_matches(&card.id, &query);
        let filter_match = model.is_none_or(|model| state.panels.filters.matches(model, &card.id));
        let marked = marks.contains_key(card.id.as_str());
        let overlay_on = result.is_some();
        let inside = highlighted
            .as_ref()
            .is_some_and(|set| set.contains(&card.id));
        let outside = highlighted
            .as_ref()
            .is_some_and(|set| !set.contains(&card.id));
        // Legacy dim semantics: outside the selected neighbourhood is 0.25
        // (as is an unmarked card under the diff overlay); a search/filter
        // miss is the lighter 0.55 dim.
        let opacity = if (overlay_on && !marked && !inside) || (outside && !(overlay_on && marked))
        {
            0.25
        } else if !matches || !filter_match {
            0.55
        } else {
            1.0
        };
        let opacity_live = {
            let mut map = state.graph.card_opacity.borrow_mut();
            if let Some(live) = map.get(card.id.as_str()) {
                live.clone()
            } else {
                let live = Live::new(opacity);
                map.insert(card.id.clone(), live.clone());
                live
            }
        };
        opacity_live.set(opacity);
        world = world.child(card_memo(
            card,
            model,
            origin,
            state.selection.contains(&card.id),
            effective_expansion.is_expanded(&card.id),
            expandable_set.contains(card.id.as_str()),
            &opacity_live,
            marks.get(card.id.as_str()).copied(),
            history_stacks.get(&card.id).copied(),
            t,
        ));
    }
    // Screen-space wrapper keeps the keyed edges layer canvas-sized (and
    // unclipped) while the world container inside carries the live camera.
    let mut canvas = el()
        .key("graph-canvas")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .clip_rounded(0.0)
        .on_drawn_layout(|s: &mut AppState, rect: [f32; 4]| {
            if rect[2] > 0.0 && rect[3] > 0.0 {
                let next = (rect[2], rect[3]);
                if s.graph.pane_size != Some(next) {
                    s.graph.pane_size = Some(next);
                }
            }
        })
        .on_wheel({
            let fallback_pane = pane;
            move |s: &mut AppState, event: WheelEvent, tx: &mut Tx| {
                wheel(s, event, fallback_pane, tx)
            }
        })
        .on_drag({
            let fallback_pane = pane;
            move |s: &mut AppState, drag: &mut Drag, tx: &mut Tx| {
                canvas_drag(s, drag, fallback_pane, tx)
            }
        });

    canvas = canvas.child(
        el().key("graph-edges")
            .absolute(0.0, 0.0)
            .size(pane.0, pane.1)
            .child(world),
    );

    // Marquee is a screen-space overlay outside the scaled world container.
    if let Some([x, y, w, h]) = state.graph.marquee {
        let rect = Rect { x, y, w, h };
        let mshape = Shape::new()
            .rect([x, y, w, h], t.accent.alpha(0.12))
            .stroke_styled(
                rect_points(&rect),
                true,
                1.0,
                StrokeStyle::new(),
                t.accent,
            );
        canvas = canvas.child(
            el().absolute(0.0, 0.0)
                .size(pane.0, pane.1)
                .shape(mshape),
        );
    }

    if let Some(result) = result {
        canvas = canvas.child(
            row()
                .key("diff-legend")
                .absolute(8.0, 8.0)
                .items_center()
                .gap(8.0)
                .padding(4.0)
                .radius(5.0)
                .fill(t.base.card)
                .border(1.0, t.border)
                .child(
                    text(format!("+{} added", result.graph.added.len()))
                        .font(type_::MONO_CAPTION)
                        .color(t.ok),
                )
                .child(
                    text(format!("~{} changed", result.graph.changed.len()))
                        .font(type_::MONO_CAPTION)
                        .color(t.warn),
                )
                .child(
                    text(format!("−{} removed", result.graph.removed.len()))
                        .font(type_::MONO_CAPTION)
                        .color(t.danger),
                ),
        );
    }

    canvas
}

/// Fetch (or build) the cached world geometry for the current layout revision.
fn world_geometry_for(state: &AppState, layout: &Layout) -> Rc<WorldGeometry> {
    {
        let cache = state.world_geometry.borrow();
        if let Some((rev, geom)) = cache.as_ref() {
            if *rev == state.layout_rev {
                return geom.clone();
            }
        }
    }
    let geom = Rc::new(graph::world_geometry(layout, ARROW_SIZE));
    *state.world_geometry.borrow_mut() = Some((state.layout_rev, geom.clone()));
    geom
}

fn shape_version(
    state: &AppState,
    highlighted: Option<&BTreeSet<String>>,
    marks: &BTreeMap<&str, Mark>,
) -> u64 {
    let mut h = DefaultHasher::new();
    state.layout_rev.hash(&mut h);
    state.active_model_rev.hash(&mut h);
    state.diff.open.hash(&mut h);
    match highlighted {
        None => 0u8.hash(&mut h),
        Some(set) => {
            1u8.hash(&mut h);
            set.len().hash(&mut h);
            for id in set {
                id.hash(&mut h);
            }
        }
    }
    marks.len().hash(&mut h);
    for (id, mark) in marks {
        id.hash(&mut h);
        mark_code(*mark).hash(&mut h);
    }
    h.finish()
}

/// The edges/lanes/ghosts/rings layer, in world-local coordinates (the world
/// container's live transform projects it to the screen).
fn world_shape(
    geom: &WorldGeometry,
    highlighted: Option<&BTreeSet<String>>,
    marks: &BTreeMap<&str, Mark>,
    result: Option<&crate::diff_engine::DiffResult>,
    t: &Theme,
) -> Shape {
    let mut shape = Shape::new();

    for lane in &geom.lanes {
        let color = lane_color(t, lane.kind_type.as_deref());
        shape = shape.rect(
            [lane.rect.x, lane.rect.y, lane.rect.w, lane.rect.h],
            color.alpha(0.08),
        );
        shape = shape.stroke_styled(
            rect_points(&lane.rect),
            true,
            1.0,
            StrokeStyle::new(),
            color.alpha(0.35),
        );
    }

    // Pre-index the diff's pin marks and added/removed ids once per shape
    // build instead of scanning every change for every edge.
    let mut pin_marks: BTreeMap<(&str, &str), Mark> = BTreeMap::new();
    let mut added_ids: BTreeSet<&str> = BTreeSet::new();
    let mut removed_ids: BTreeSet<&str> = BTreeSet::new();
    if let Some(result) = result {
        for change in &result.graph.changed {
            for pin in &change.pins {
                let (a, b) = match pin.end() {
                    deccy::diff::End::Head => (change.id.as_str(), pin.id()),
                    deccy::diff::End::Tail => (pin.id(), change.id.as_str()),
                };
                let mark = match pin {
                    deccy::diff::PinChange::Added { .. } => Mark::Added,
                    deccy::diff::PinChange::Removed { .. } => Mark::Removed,
                    deccy::diff::PinChange::Repinned { .. } => Mark::Changed,
                };
                let entry = pin_marks.entry((a, b)).or_insert(mark);
                *entry = stronger(Some(*entry), mark);
            }
        }
        for summary in &result.graph.added {
            added_ids.insert(summary.id.as_str());
        }
        for summary in &result.graph.removed {
            removed_ids.insert(summary.id.as_str());
        }
    }

    for edge in &geom.edges {
        let dim =
            highlighted.is_some_and(|set| !set.contains(&edge.from) && !set.contains(&edge.to));
        let marked = if removed_ids.contains(edge.from.as_str())
            || removed_ids.contains(edge.to.as_str())
        {
            Some(Mark::Removed)
        } else {
            let mut mark = pin_marks
                .get(&(edge.from.as_str(), edge.to.as_str()))
                .copied();
            if added_ids.contains(edge.from.as_str()) || added_ids.contains(edge.to.as_str()) {
                mark = Some(stronger(mark, Mark::Added));
            }
            mark
        };
        // In diff view amber means exclusively "changed": the stale edge tint
        // is suppressed under an answered overlay.
        let mut color = edge_color(
            t,
            if result.is_some() {
                EdgeFlags {
                    stale: false,
                    ..edge.flags
                }
            } else {
                edge.flags
            },
        );
        let mut width = EDGE_WIDTH;
        let mut style = if edge.flags.stale || edge.flags.unpinned || edge.flags.dangling {
            StrokeStyle::new().with_dash_array([6.0, 4.0])
        } else {
            StrokeStyle::new()
        };
        if let Some(mark) = marked {
            // A marked edge is solid and thick in the mark colour whatever
            // its stale/unpinned/dangling flags say.
            color = mark_color(mark, t);
            width = EDGE_WIDTH * 2.0;
            style = StrokeStyle::new();
        } else if dim {
            color = color.alpha(color.a * super::theme::DIFF_EDGE_DIM_ALPHA);
        } else if let Some(result) = result {
            let from_marked = marks.contains_key(edge.from.as_str());
            let to_marked = marks.contains_key(edge.to.as_str());
            let removed_endpoint = removed_ids.contains(edge.from.as_str())
                || removed_ids.contains(edge.to.as_str());
            let alpha = if removed_endpoint || (from_marked && to_marked) {
                1.0
            } else if from_marked || to_marked {
                0.45
            } else {
                0.15
            };
            color = color.alpha(color.a * alpha);
        }
        shape = shape.stroke_styled(edge.points.clone(), false, width, style, color);
        shape = shape.fill(
            edge.arrow
                .iter()
                .map(|point| [point[0], point[1]])
                .collect::<Vec<_>>(),
            color,
        );
    }

    for card in &geom.cards {
        if card.ghost {
            shape = shape.stroke_styled(
                rounded_points(&card.rect, 4.0),
                true,
                1.0,
                StrokeStyle::new().with_dash_array([4.0, 3.0]),
                t.danger,
            );
            continue;
        }
        if let Some(mark) = marks.get(card.id.as_str()) {
            let color = mark_color(*mark, t);
            let ring = Rect {
                x: card.rect.x - 3.0,
                y: card.rect.y - 3.0,
                w: card.rect.w + 6.0,
                h: card.rect.h + 6.0,
            };
            shape = shape.stroke_styled(
                rounded_points(&ring, 6.0),
                true,
                2.2,
                StrokeStyle::new(),
                color,
            );
        }
    }
    shape
}

#[derive(Clone, Copy)]
enum FaceKind {
    Decision = 0,
    Connector = 1,
    Ghost = 2,
}

fn mark_code(mark: Mark) -> u8 {
    match mark {
        Mark::Added => 0,
        Mark::Changed => 1,
        Mark::Removed => 2,
    }
}

fn card_face<'a>(
    card: &'a Card,
    model: Option<&'a Model>,
    t: &Theme,
) -> (Cow<'a, str>, Cow<'a, str>, FaceKind, Color) {
    let id = &card.id;
    let node = model.and_then(|model| model.nodes.get(id));
    let ghost = model.and_then(|model| model.ghosts.get(id));
    match (node, ghost) {
        (Some(node), _) => {
            let (kind, accent) = match node.kind {
                deccy::record::Kind::Decision => (FaceKind::Decision, t.accent),
                deccy::record::Kind::Connector => (FaceKind::Connector, t.purple),
            };
            let title = if node.title.is_empty() {
                Cow::Borrowed("(untitled)")
            } else {
                Cow::Borrowed(node.title.as_str())
            };
            (Cow::Borrowed(node.short.as_str()), title, kind, accent)
        }
        (None, Some(ghost)) => (
            Cow::Borrowed(ghost.short.as_str()),
            Cow::Borrowed("missing node"),
            FaceKind::Ghost,
            t.danger,
        ),
        (None, None) => (
            Cow::Owned(id.chars().take(8).collect()),
            Cow::Borrowed("(unknown)"),
            FaceKind::Ghost,
            t.danger,
        ),
    }
}

/// One memoized card. The outer memo key covers every input that changes the
/// built card tree; nested head/title memos keep text shaping intact when only
/// the outer opacity/selection/border changes (search, hover, selection).
fn card_memo(
    card: &Card,
    model: Option<&Model>,
    origin: (f32, f32),
    is_selected: bool,
    expanded: bool,
    expandable: bool,
    opacity: &Live<f32>,
    mark: Option<Mark>,
    stack_count: Option<usize>,
    t: &Theme,
) -> El {
    let (short, title, face, accent) = card_face(card, model, t);
    let removed = mark == Some(Mark::Removed);

    let mut head_hasher = DefaultHasher::new();
    short.as_ref().hash(&mut head_hasher);
    (face as u8).hash(&mut head_hasher);
    expandable.hash(&mut head_hasher);
    expanded.hash(&mut head_hasher);
    stack_count.hash(&mut head_hasher);
    let head_version = head_hasher.finish();

    let mut title_hasher = DefaultHasher::new();
    title.as_ref().hash(&mut title_hasher);
    removed.hash(&mut title_hasher);
    let title_version = title_hasher.finish();

    let local_x = card.rect.x - origin.0;
    let local_y = card.rect.y - origin.1;
    let width = card.rect.w.max(1.0);
    let height = card.rect.h.max(1.0);

    let mut outer_hasher = DefaultHasher::new();
    local_x.to_bits().hash(&mut outer_hasher);
    local_y.to_bits().hash(&mut outer_hasher);
    width.to_bits().hash(&mut outer_hasher);
    height.to_bits().hash(&mut outer_hasher);
    is_selected.hash(&mut outer_hasher);
    mark.map(mark_code).hash(&mut outer_hasher);
    head_version.hash(&mut outer_hasher);
    title_version.hash(&mut outer_hasher);
    let outer_version = outer_hasher.finish();

    memo(format!("card-{}", card.id), outer_version, || {
        let head_el = memo(format!("cardhead:{}", card.id), head_version, || {
            card_head(
                &card.id,
                short.as_ref(),
                accent,
                expandable,
                expanded,
                stack_count,
                t,
            )
        });
        let title_el = memo(format!("cardtitle:{}", card.id), title_version, || {
            card_title(title.as_ref(), removed, t)
        });
        let fill = if is_selected {
            t.selection
        } else {
            t.base.card
        };
        let border_color = if is_selected {
            t.accent
        } else if let Some(mark) = mark {
            mark_color(mark, t)
        } else {
            t.border
        };
        let border_width = if is_selected {
            SELECTED_BORDER
        } else {
            CARD_BORDER
        };
        let card_id = card.id.clone();
        let menu_id = card.id.clone();
        let hover_id = card.id.clone();
        let drag_id = card.id.clone();
        el().absolute(local_x, local_y)
            .size(width, height)
            .padding(CARD_PAD)
            .radius(CARD_RADIUS)
            .gap(CARD_GAP)
            .live_opacity(opacity)
            .fill(fill)
            .border(border_width, border_color)
            .on_press(move |s: &mut AppState, tx: &mut rune::Tx| {
                let order = super::selectable_order(s);
                let mods = tx.mods();
                if mods.cmd {
                    s.selection.toggle(&card_id, &order);
                } else if mods.shift {
                    s.selection.extend(&card_id, &order);
                } else {
                    s.selection.select_only(&card_id, &order);
                }
                s.graph.focused = Some(card_id.clone());
                s.refresh_rationale_cache();
            })
            .on_secondary_press(move |s: &mut AppState, _press, _tx| {
                s.panels.claim_menu = None;
                s.panels.context_menu = Some(menu_id.clone());
            })
            .on_hover_change(move |s: &mut AppState, inside, tx: &mut Tx| {
                // Always keep the hover identity accurate: Rune does not
                // re-deliver a suppressed transition, so dropping hover state
                // after a camera gesture would lose hover-enter/leave events.
                // Only skip the view commit when the drawn hover card is
                // unchanged.
                let changed = if inside {
                    if s.panels.hover_card.as_deref() == Some(hover_id.as_str()) {
                        false
                    } else {
                        s.panels.hover_card = Some(hover_id.clone());
                        true
                    }
                } else if s.panels.hover_card.as_deref() == Some(hover_id.as_str()) {
                    s.panels.hover_card = None;
                    true
                } else {
                    false
                };
                if !changed {
                    tx.live_only();
                }
            })
            .on_drag(move |s: &mut AppState, drag: &mut Drag, tx: &mut Tx| {
                card_drag(s, drag, &drag_id, tx);
            })
            .child(head_el)
            .child(title_el)
    })
}

fn card_head(
    id: &str,
    short: &str,
    accent: Color,
    expandable: bool,
    expanded: bool,
    stack_count: Option<usize>,
    t: &Theme,
) -> El {
    let caption = type_::MONO_CAPTION;
    let mut head = row().w_full().items_center().gap(HEAD_GAP);
    // Card faces carry the short id and title only: no kind glyphs.
    head = head.child(text(short).font(caption).color(accent));
    head = head.child(el().grow(1.0));
    if let Some(count) = stack_count.filter(|count| *count >= 2) {
        let stack_node = id.to_string();
        head = head.child(
            el().key(format!("history-stack-count:{}", id))
                .px(3.0)
                .radius(3.0)
                .fill(t.raised)
                .on_press(move |s: &mut AppState, _tx: &mut rune::Tx| {
                    s.open_history_versions(&stack_node);
                })
                .child(text(format!("×{count}")).font(caption).color(t.warn)),
        );
    }
    if expandable {
        let expand_id = id.to_string();
        head = head.child(
            el().key(format!("expand-{id}"))
                .size(CHIP, CHIP)
                .radius(CHIP * 0.5)
                .center()
                .fill(t.raised)
                .on_press(move |s: &mut AppState, _tx: &mut rune::Tx| {
                    let was_expanded = s.expansion.is_expanded(&expand_id);
                    s.toggle_expansion(&expand_id);
                    s.panels.toast = Some(format!(
                        "{} {}",
                        if was_expanded { "collapsed" } else { "expanded" },
                        expand_id.chars().take(8).collect::<String>()
                    ));
                })
                .child(
                    text(if expanded { "-" } else { "+" })
                        .font(caption)
                        .color(t.base.text),
                ),
        );
    }
    head
}

fn card_title(title: &str, removed: bool, t: &Theme) -> El {
    text(title)
        .font(type_::BODY)
        .color(if removed { t.danger } else { t.base.text })
        .truncate()
        .w_full()
}

/// Card drag: a 4-point threshold, then the card's world centre follows the
/// pointer (screen travel divided by zoom). Only that card's manual position
/// changes; the layout keeps every other card where it was. Geometry and the
/// current camera are read from state so memoized handlers never go stale.
fn card_drag(state: &mut AppState, drag: &mut Drag, id: &str, tx: &mut Tx) {
    match drag.phase {
        Phase::Down => {
            let start_centre = state
                .layout
                .as_ref()
                .and_then(|layout| layout.cards.iter().find(|card| card.id == id))
                .map(|card| card.rect.centre())
                .unwrap_or((0.0, 0.0));
            drag.set_data_xy([start_centre.0, start_centre.1]);
            let pane = handler_pane(state, state.graph.pane_size.unwrap_or((1.0, 1.0)));
            let viewport = state.camera_viewport(pane);
            drag.set_data_rect([0.0, 0.0, viewport.pan.0, viewport.pan.1]);
        }
        Phase::Move => {
            if graph::is_click((0.0, 0.0), (drag.dx, drag.dy)) {
                return;
            }
            let pane = handler_pane(state, state.graph.pane_size.unwrap_or((1.0, 1.0)));
            if state.graph.fit_mode {
                let viewport = state.camera_viewport(pane);
                state.set_camera(viewport);
            }
            if state.settings.group_by_type {
                // Grouped lanes are structural: a card drag pans instead.
                let stored = drag.data_rect();
                let (base_x, base_y) = if stored == [0.0; 4] {
                    (state.graph.pan.0, state.graph.pan.1)
                } else {
                    (stored[2], stored[3])
                };
                let new_pan = (base_x + drag.dx, base_y + drag.dy);
                let viewport = Viewport {
                    pan: new_pan,
                    zoom: state.graph.zoom,
                };
                state.graph.pan = new_pan;
                state.sync_camera_live(viewport);
                tx.live_only();
                return;
            }
            let start = drag.data_xy();
            let zoom = state.graph.zoom.max(0.05);
            let centre =
                graph::drag_centre((start[0], start[1]), (0.0, 0.0), (drag.dx, drag.dy), zoom);
            state.graph.positions.insert(id.to_string(), centre);
            // Move just the dragged card while the pointer is down; the full
            // layout (including incident edges) is rebuilt once on release.
            let moved = if let Some(layout) = state.layout.as_mut() {
                crate::layout::move_card_incremental(layout, id, centre)
            } else {
                false
            };
            if moved {
                state.layout_rev = state.layout_rev.wrapping_add(1);
            }
        }
        Phase::Up => {
            if state.graph.positions.contains_key(id) {
                state.rebuild_layout();
            }
        }
    }
}

/// Canvas drag: a platform-modified press marquees; a plain press pans, and a
/// clean click on empty canvas clears the selection and search (the legacy
/// pane's behaviour).
fn canvas_drag(state: &mut AppState, drag: &mut Drag, fallback_pane: (f32, f32), tx: &mut Tx) {
    let pane = handler_pane(state, fallback_pane);
    match drag.phase {
        Phase::Down => {
            // A new press never inherits an old marquee.
            let had_marquee = state.graph.marquee.take().is_some();
            let viewport = state.camera_viewport(pane);
            drag.set_data_rect([drag.x, drag.y, viewport.pan.0, viewport.pan.1]);
            if !had_marquee {
                tx.live_only();
            }
        }
        Phase::Move => {
            let start = drag.data_rect();
            if drag.press_mods().cmd {
                let current = (start[0] + drag.dx, start[1] + drag.dy);
                let area = graph::marquee_rect((start[0], start[1]), current);
                state.graph.marquee = Some([area.x, area.y, area.w, area.h]);
            } else if !graph::is_click((0.0, 0.0), (drag.dx, drag.dy)) {
                let base = state.camera_viewport(pane);
                let new_pan = (start[2] + drag.dx, start[3] + drag.dy);
                let viewport = Viewport {
                    pan: new_pan,
                    zoom: base.zoom,
                };
                state.set_camera(viewport);
                tx.live_only();
            } else {
                tx.live_only();
            }
        }
        Phase::Up => {
            let start = drag.data_rect();
            if drag.press_mods().cmd {
                let area = graph::marquee_rect(
                    (start[0], start[1]),
                    (start[0] + drag.dx, start[1] + drag.dy),
                );
                let viewport = state.camera_viewport(pane);
                marquee_select(state, &area, viewport);
            } else if graph::is_click((0.0, 0.0), (drag.dx, drag.dy)) {
                // Empty-canvas click: drop the selection and leave the search
                // field (the spotlight), but keep the query itself. Esc is the
                // action that clears it, exactly like the legacy pane's
                // `clear_selection(); search.active = false`.
                state.selection.clear();
                state.graph.focused = None;
                state.refresh_rationale_cache();
                if tx.text_focused() {
                    tx.blur();
                }
            }
            state.graph.marquee = None;
        }
    }
}

/// Union every real card intersecting the marquee into the selection.
fn marquee_select(state: &mut AppState, area: &Rect, viewport: Viewport) {
    let Some(layout) = &state.layout else {
        return;
    };
    let hits: Vec<String> = layout
        .cards
        .iter()
        .filter(|card| !card.ghost)
        .filter(|card| graph::rects_intersect(&graph::screen_rect(&card.rect, &viewport), area))
        .map(|card| card.id.clone())
        .collect();
    let order = super::selectable_order(state);
    if !hits.iter().any(|id| order.contains(id)) {
        return;
    }
    state.selection.add_many(&hits, &order);
    state.graph.focused = state.selection.primary().map(str::to_string);
    state.refresh_rationale_cache();
}

/// Wheel over the canvas: plain/⌘ zooms at the cursor, shift or a horizontal
/// wheel pans. Always consumed so the canvas never scrolls away. Reads the
/// current camera from state (never a captured viewport base) and publishes
/// the new camera live without re-running the view.
fn wheel(state: &mut AppState, event: WheelEvent, fallback_pane: (f32, f32), tx: &mut Tx) -> bool {
    let pane = handler_pane(state, fallback_pane);
    let base = state.camera_viewport(pane);
    let delta = if event.mods.shift {
        // Shift re-routes a vertical wheel into dx; pan by the original travel.
        (event.dx, event.unrouted_dy.unwrap_or(event.dy))
    } else {
        (event.dx, event.dy)
    };
    match graph::scroll_intent(event.mods.shift, delta) {
        graph::ScrollIntent::Pan((dx, dy)) => {
            let (px, py) = graph::scroll_pan((dx, dy));
            let mut viewport = base;
            viewport.pan_by(px, py);
            if viewport != base {
                state.set_camera(viewport);
            }
        }
        graph::ScrollIntent::Zoom(dy) => {
            let factor = graph::zoom_factor(dy);
            if factor.is_finite() && factor > 0.0 {
                let anchor = if event.x.is_finite()
                    && event.y.is_finite()
                    && event.x >= 0.0
                    && event.y >= 0.0
                    && event.x < pane.0
                    && event.y < pane.1
                {
                    (event.x, event.y)
                } else {
                    (pane.0 * 0.5, pane.1 * 0.5)
                };
                let floor = state
                    .layout
                    .as_ref()
                    .map(|layout| Viewport::zoom_out_floor(&layout.bounds, pane))
                    .unwrap_or(0.0);
                let mut viewport = base;
                viewport.zoom_at(anchor, factor, floor);
                // A zero delta (or a step already at the floor) changes
                // nothing and must not pin the fitted view.
                if viewport != base {
                    state.set_camera(viewport);
                }
            }
        }
    }
    tx.live_only();
    true
}

fn edge_color(t: &Theme, flags: EdgeFlags) -> Color {
    if flags.cycle || flags.dangling {
        t.danger
    } else if flags.stale {
        t.warn
    } else if flags.unpinned {
        t.base.text_secondary
    } else {
        t.border
    }
}

fn mark_color(mark: Mark, t: &Theme) -> Color {
    match mark {
        Mark::Added => t.ok,
        Mark::Changed => t.warn,
        Mark::Removed => t.danger,
    }
}

/// Priority among edge marks: Removed > Added > Changed.
fn stronger(current: Option<Mark>, next: Mark) -> Mark {
    let rank = |mark: Mark| match mark {
        Mark::Removed => 3,
        Mark::Added => 2,
        Mark::Changed => 1,
    };
    match current {
        Some(current) if rank(current) >= rank(next) => current,
        _ => next,
    }
}

fn lane_color(t: &Theme, kind_type: Option<&str>) -> Color {
    match kind_type {
        Some("storage") => t.warn,
        Some("model") => t.purple,
        Some("intent") => t.ok,
        Some("non-contradiction") | Some("schema") => t.accent,
        _ => t.accent,
    }
}

fn rect_points(rect: &Rect) -> Vec<[f32; 2]> {
    vec![
        [rect.x, rect.y],
        [rect.x + rect.w, rect.y],
        [rect.x + rect.w, rect.y + rect.h],
        [rect.x, rect.y + rect.h],
    ]
}

/// Rounded-rectangle outline points (clockwise), for dashed ghosts and rings.
fn rounded_points(rect: &Rect, radius: f32) -> Vec<[f32; 2]> {
    let radius = radius.min(rect.w * 0.5).min(rect.h * 0.5).max(0.0);
    if radius <= 0.0 {
        return rect_points(rect);
    }
    let (l, t, r, b) = (rect.x, rect.y, rect.x + rect.w, rect.y + rect.h);
    let steps = 5;
    let mut points = Vec::with_capacity((steps + 1) * 4);
    let corners = [
        (r - radius, t + radius, -std::f32::consts::FRAC_PI_2),
        (r - radius, b - radius, 0.0),
        (l + radius, b - radius, std::f32::consts::FRAC_PI_2),
        (l + radius, t + radius, std::f32::consts::PI),
    ];
    for (cx, cy, start) in corners {
        for step in 0..=steps {
            let angle = start + std::f32::consts::FRAC_PI_2 * step as f32 / steps as f32;
            points.push([cx + radius * angle.cos(), cy + radius * angle.sin()]);
        }
    }
    points
}

/// Missing store, empty store, or no matches: always says which.
fn empty_state(state: &AppState, t: &Theme) -> El {
    let (title, detail) = match &state.load_error {
        Some(error) => ("no store loaded", error.clone()),
        None if state.model.is_some() => {
            ("empty graph", "the store has no visible nodes".to_string())
        }
        None => (
            "empty",
            "point deccy-gui at a directory containing .deccy".to_string(),
        ),
    };
    col()
        .w_full()
        .h_full()
        .center()
        .gap(6.0)
        .padding(24.0)
        .fill(t.canvas)
        .child(text(title).font(type_::TITLE).color(t.base.text))
        .child(text(detail).font(type_::BODY).color(t.base.text_secondary))
        .child(
            text(super::chrome::store_name(state))
                .font(type_::MONO_CAPTION)
                .color(t.base.text_secondary),
        )
        .child(
            text("r reloads · / searches · j/k walks nodes")
                .font(type_::MONO_CAPTION)
                .color(t.base.text_secondary),
        )
}
