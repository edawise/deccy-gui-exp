//! Centre pane: the graph canvas, its header, edges and cards.
//!
//! The pane projects the pure [`crate::layout::Layout`] through an app-owned
//! [`Viewport`] (`screen = world * zoom + pan`). Cards stay absolutely
//! positioned Rune elements; edges, lanes, ghosts and diff rings are painted as
//! one keyed [`Shape`] layer under them. Nothing here reads files or runs
//! processes: every input is already in [`AppState`].

use std::collections::{BTreeMap, BTreeSet};

use rune::tok::type_;
use rune::{col, el, row, text, Color, Drag, El, Phase, Shape, StrokeStyle, Tx, WheelEvent};

use crate::app_state::AppState;
use crate::diff_engine::Mark;
use crate::graph::{self, Viewport};
use crate::layout::{Card, EdgeFlags, Layout, Rect};
use crate::model::Model;

use super::theme::{Theme, DRAWER_HEADER_H, STATUS_H, TOOLBAR_H};
use super::widgets::badge;

const GRAPH_HEADER_H: f32 = 30.0;
const EDGE_WIDTH: f32 = 1.4;
const ARROW_SIZE: f32 = 9.0;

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
    let viewport = effective_viewport(state, cx);
    let pane = pane_size(state, cx);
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
                .color(t.base.text_secondary),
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
        .child(graph_canvas(state, layout, model, viewport, pane, t))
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

/// The viewport actually drawn: the fitted camera while `fit_mode` is on,
/// otherwise the pinned wheel/drag camera. `pane` is already measured, so this
/// is also usable from press handlers (which only see `AppState`).
fn current_viewport(state: &AppState, pane: (f32, f32)) -> Viewport {
    if state.graph.fit_mode {
        if let Some(layout) = &state.layout {
            return Viewport::fit(&layout.bounds, pane, &layout.zoom_to_fit);
        }
    }
    Viewport {
        pan: state.graph.pan,
        zoom: state.graph.zoom,
    }
}

fn effective_viewport(state: &AppState, cx: &rune::Cx<AppState>) -> Viewport {
    current_viewport(state, pane_size(state, cx))
}

/// Header +/-: step from the zoom actually displayed (the fitted view on the
/// first press), anchored at the pane centre, then pin the camera.
fn step_zoom(state: &mut AppState, pane: (f32, f32), factor: f32) {
    let base = current_viewport(state, pane);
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
    state.graph.fit_mode = false;
    state.graph.zoom = viewport.zoom;
    state.graph.pan = viewport.pan;
}

fn graph_canvas(
    state: &AppState,
    layout: &Layout,
    model: Option<&Model>,
    viewport: Viewport,
    pane: (f32, f32),
    t: &Theme,
) -> El {
    let selected = state.selection.primary().map(str::to_string);
    let highlighted = selected_neighbourhood(state, model);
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
    let shape = canvas_shape(
        layout,
        &viewport,
        t,
        highlighted.as_ref(),
        &marks,
        result,
        state.graph.marquee,
    );

    let mut canvas = el()
        .key("graph-canvas")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .clip_rounded(0.0)
        .on_drawn_layout(|s: &mut AppState, rect: [f32; 4]| {
            if rect[2] > 0.0 && rect[3] > 0.0 {
                s.graph.pane_size = Some((rect[2], rect[3]));
            }
        })
        .on_wheel({
            let base = viewport;
            move |s: &mut AppState, event: WheelEvent, _tx: &mut Tx| wheel(s, event, base, pane)
        })
        .on_drag({
            let base = viewport;
            move |s: &mut AppState, drag: &mut Drag, tx: &mut Tx| canvas_drag(s, drag, base, tx)
        });

    canvas = canvas.child(
        el().key("graph-edges")
            .absolute(0.0, 0.0)
            .size(pane.0, pane.1)
            .shape(shape),
    );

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

    // Lane headers paint below the cards and take no presses.
    for lane in &layout.lanes {
        let rect = graph::screen_rect(&lane.header, &viewport);
        let color = lane_color(t, lane.kind_type.as_deref());
        canvas = canvas.child(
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
        let versions = state.history.contributed_state(&dag);
        versions
            .stacks()
            .filter_map(|stack| {
                let count = stack.len();
                (count >= 2).then(|| (stack.node().to_string(), count))
            })
            .collect()
    };
    let effective_expansion = state.effective_expansion();
    for card in &layout.cards {
        let matches = query.is_empty()
            || model.is_some_and(|model| super::node_matches(model, &card.id, &query));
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
        canvas = canvas.child(card_el(
            card,
            model,
            viewport,
            selected.as_deref(),
            state.selection.contains(&card.id),
            effective_expansion.is_expanded(&card.id),
            opacity,
            marks.get(card.id.as_str()).copied(),
            state.diff.open,
            history_stacks.get(&card.id).copied(),
            t,
        ));
    }
    canvas
}

/// The edges/lanes/ghosts/rings layer, in canvas-local screen space.
fn canvas_shape(
    layout: &Layout,
    viewport: &Viewport,
    t: &Theme,
    highlighted: Option<&BTreeSet<String>>,
    marks: &BTreeMap<&str, Mark>,
    result: Option<&crate::diff_engine::DiffResult>,
    marquee: Option<[f32; 4]>,
) -> Shape {
    let zoom = viewport.zoom.max(0.05);
    let mut shape = Shape::new();

    for lane in &layout.lanes {
        let rect = graph::screen_rect(&lane.rect, viewport);
        let color = lane_color(t, lane.kind_type.as_deref());
        shape = shape.rect([rect.x, rect.y, rect.w, rect.h], color.alpha(0.08));
        shape = shape.stroke_styled(
            rect_points(&rect),
            true,
            1.0,
            StrokeStyle::new(),
            color.alpha(0.35),
        );
    }

    for edge in &layout.edges {
        let points: Vec<[f32; 2]> = if edge.path.is_empty() {
            graph::cubic_points(
                viewport.screen(edge.start),
                viewport.screen(edge.c1),
                viewport.screen(edge.c2),
                viewport.screen(edge.end),
                20,
            )
            .into_iter()
            .map(|point| [point.0, point.1])
            .collect()
        } else {
            edge.path
                .iter()
                .map(|point| {
                    let (x, y) = viewport.screen(*point);
                    [x, y]
                })
                .collect()
        };
        if points.len() < 2 {
            continue;
        }
        let dim =
            highlighted.is_some_and(|set| !set.contains(&edge.from) && !set.contains(&edge.to));
        let marked = result.and_then(|result| edge_mark(result, &edge.from, &edge.to));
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
            StrokeStyle::new().with_dash_array([6.0 * zoom, 4.0 * zoom])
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
            // Legacy edge alpha semantics: an edge outside the selected
            // neighbourhood fades to DIFF_EDGE_DIM_ALPHA (0.15), not the
            // generic half-strength dim; edges touching the neighbourhood stay
            // at full strength.
            color = color.alpha(color.a * super::theme::DIFF_EDGE_DIM_ALPHA);
        } else if let Some(result) = result {
            // Under an answered overlay edges scale by their endpoints' marks:
            // 15% when neither is marked, 45% when exactly one is, full when
            // both are (or either endpoint is removed).
            let from_marked = marks.contains_key(edge.from.as_str());
            let to_marked = marks.contains_key(edge.to.as_str());
            let removed_endpoint = result
                .graph
                .removed
                .iter()
                .any(|summary| summary.id == edge.from || summary.id == edge.to);
            let alpha = if removed_endpoint || (from_marked && to_marked) {
                1.0
            } else if from_marked || to_marked {
                0.45
            } else {
                0.15
            };
            color = color.alpha(color.a * alpha);
        }
        shape = shape.stroke_styled(points.clone(), false, width, style, color);
        let arrow = graph::arrowhead(
            viewport.screen(edge.end),
            if points.len() >= 2 {
                (points[points.len() - 2][0], points[points.len() - 2][1])
            } else {
                viewport.screen(edge.c2)
            },
            (ARROW_SIZE * zoom).clamp(4.0, ARROW_SIZE),
        );
        shape = shape.fill(
            arrow
                .iter()
                .map(|point| [point.0, point.1])
                .collect::<Vec<_>>(),
            color,
        );
    }

    for card in &layout.cards {
        let rect = graph::screen_rect(&card.rect, viewport);
        if card.ghost {
            shape = shape.stroke_styled(
                rounded_points(&rect, 4.0),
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
                x: rect.x - 3.0,
                y: rect.y - 3.0,
                w: rect.w + 6.0,
                h: rect.h + 6.0,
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

    if let Some([x, y, w, h]) = marquee {
        shape = shape.rect([x, y, w, h], t.accent.alpha(0.12));
        shape = shape.stroke_styled(
            rect_points(&Rect { x, y, w, h }),
            true,
            1.0,
            StrokeStyle::new(),
            t.accent,
        );
    }
    shape
}

fn card_el(
    card: &Card,
    model: Option<&Model>,
    viewport: Viewport,
    _primary: Option<&str>,
    is_selected: bool,
    expanded: bool,
    opacity: f32,
    mark: Option<Mark>,
    diff_open: bool,
    stack_count: Option<usize>,
    t: &Theme,
) -> El {
    let id = card.id.clone();
    let node = model.and_then(|model| model.nodes.get(&id));
    let ghost = model.and_then(|model| model.ghosts.get(&id));
    let (short, title, _kind, accent) = match (node, ghost) {
        (Some(node), _) => {
            let kind = match node.kind {
                deccy::record::Kind::Decision => "decision",
                deccy::record::Kind::Connector => "connector",
            };
            (
                node.short.clone(),
                if node.title.is_empty() {
                    "(untitled)".to_string()
                } else {
                    node.title.clone()
                },
                kind.to_string(),
                if node.kind == deccy::record::Kind::Decision {
                    t.accent
                } else {
                    t.purple
                },
            )
        }
        (None, Some(ghost)) => (
            ghost.short.clone(),
            "missing node".to_string(),
            "ghost".to_string(),
            t.danger,
        ),
        (None, None) => (
            id.chars().take(8).collect(),
            "(unknown)".to_string(),
            "ghost".to_string(),
            t.danger,
        ),
    };
    // Expansion is frozen while a diff overlay is displayed: the +/- chip is
    // hidden and the menu rows are disabled.
    let expandable = !diff_open
        && model.is_some_and(|model| crate::expansion::is_expandable(model, &id));

    // Everything inside a card tracks the projected card size, exactly like the
    // legacy pane's `theme::scale`: typography, padding, gaps, radii, borders and
    // the expand chip are all linear in the effective zoom, with no lower clamp
    // that could let the content outgrow the card at fit zoom. Text may become
    // tiny, but the geometry stays correct.
    let zoom = viewport.zoom.max(0.01);
    let scale = zoom;
    let rect = graph::screen_rect(&card.rect, &viewport);
    let caption = scaled_style(type_::MONO_CAPTION, scale);
    let body = scaled_style(type_::BODY, scale);
    // The chip keeps a 1pt floor but is clamped to half the card's own screen
    // size, so it always lies strictly inside the card rect (and stays hittable
    // instead of being covered by a later card).
    let chip = (18.0 * scale).max(1.0).min(rect.w * 0.5).min(rect.h * 0.5);
    let pad = 5.0 * scale;
    let gap = 3.0 * scale;
    let radius = 6.0 * scale;
    let head_gap = 4.0 * scale;
    let border = scale;
    let selected_border = 1.5 * scale;

    let mut head = row().w_full().items_center().gap(head_gap);
    // Labels are dropped before they could push the chip out of a card too
    // small to hold them (their font size has a 1pt floor, so at extreme
    // zoom-out they no longer shrink with the card).
    let labels_fit = rect.w >= 8.0;
    if labels_fit {
        // Card faces carry the short id and title only: no kind glyphs.
        head = head.child(text(short).font(caption).color(accent));
    }
    head = head.child(el().grow(1.0));
    if let Some(count) = stack_count.filter(|count| *count >= 2 && labels_fit) {
        let stack_node = id.clone();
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
        let expand_id = id.clone();
        let now_expanded = expanded;
        head = head.child(
            el().key(format!("expand-{id}"))
                .size(chip, chip)
                .radius(chip * 0.5)
                .center()
                .fill(t.raised)
                .on_press(move |s: &mut AppState, _tx: &mut rune::Tx| {
                    s.toggle_expansion(&expand_id);
                    s.panels.toast = Some(format!(
                        "{} {}",
                        if now_expanded {
                            "collapsed"
                        } else {
                            "expanded"
                        },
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

    let card_id = card.id.clone();
    let drag_id = card.id.clone();
    let menu_id = id.clone();
    let hover_id = id.clone();
    let start_centre = card.rect.centre();
    let base = viewport;
    el().key(format!("card-{}", card.id))
        .absolute(rect.x, rect.y)
        .size(rect.w.max(1.0), rect.h.max(1.0))
        .padding(pad)
        .radius(radius)
        .gap(gap)
        .opacity(opacity)
        .fill(if is_selected {
            t.selection
        } else {
            t.base.card
        })
        .border(
            if is_selected { selected_border } else { border },
            if is_selected {
                t.accent
            } else if mark.is_some() {
                mark.map(|mark| mark_color(mark, t)).unwrap_or(t.border)
            } else {
                t.border
            },
        )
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
        .on_hover_change(move |s: &mut AppState, inside, _tx| {
            if inside {
                s.panels.hover_card = Some(hover_id.clone());
            } else if s.panels.hover_card.as_deref() == Some(hover_id.as_str()) {
                s.panels.hover_card = None;
            }
        })
        .on_drag(move |s: &mut AppState, drag: &mut Drag, _tx: &mut Tx| {
            card_drag(s, drag, &drag_id, start_centre, base);
        })
        .child(head)
        .child(
            text(title)
                .font(body)
                .color(if mark == Some(Mark::Removed) {
                    t.danger
                } else {
                    t.base.text
                })
                .truncate()
                .w_full(),
        )
}

/// Scale one text style with the card, preserving family/weight/features.
fn scaled_style(style: rune::TextStyle, scale: f32) -> rune::TextStyle {
    let mut scaled = style;
    scaled.size = (style.size * scale).max(1.0);
    if style.line_height > 0.0 {
        scaled.line_height = style.line_height * scale;
    }
    scaled.tracking = style.tracking * scale;
    scaled
}

/// Card drag: a 4-point threshold, then the card's world centre follows the
/// pointer (screen travel divided by zoom). Only that card's manual position
/// changes; the layout keeps every other card where it was.
fn card_drag(
    state: &mut AppState,
    drag: &mut Drag,
    id: &str,
    start_centre: (f32, f32),
    base: Viewport,
) {
    match drag.phase {
        Phase::Down => drag.set_data_xy([start_centre.0, start_centre.1]),
        Phase::Move => {
            if graph::is_click((0.0, 0.0), (drag.dx, drag.dy)) {
                return;
            }
            if state.graph.fit_mode {
                state.graph.fit_mode = false;
                state.graph.zoom = base.zoom;
                state.graph.pan = base.pan;
            }
            if state.settings.group_by_type {
                // Grouped lanes are structural: a card drag pans instead.
                let stored = drag.data_rect();
                let (base_x, base_y) = if stored == [0.0; 4] {
                    drag.set_data_rect([0.0, 0.0, state.graph.pan.0, state.graph.pan.1]);
                    (state.graph.pan.0, state.graph.pan.1)
                } else {
                    (stored[2], stored[3])
                };
                state.graph.pan = (base_x + drag.dx, base_y + drag.dy);
                return;
            }
            let start = drag.data_xy();
            let zoom = state.graph.zoom.max(0.05);
            let centre =
                graph::drag_centre((start[0], start[1]), (0.0, 0.0), (drag.dx, drag.dy), zoom);
            state.graph.positions.insert(id.to_string(), centre);
            state.rebuild_layout();
        }
        Phase::Up => {}
    }
}

/// Canvas drag: a platform-modified press marquees; a plain press pans, and a
/// clean click on empty canvas clears the selection and search (the legacy
/// pane's behaviour).
fn canvas_drag(state: &mut AppState, drag: &mut Drag, base: Viewport, tx: &mut Tx) {
    match drag.phase {
        Phase::Down => {
            // A new press never inherits an old marquee.
            state.graph.marquee = None;
            drag.set_data_rect([drag.x, drag.y, base.pan.0, base.pan.1]);
        }
        Phase::Move => {
            let start = drag.data_rect();
            if drag.press_mods().cmd {
                let current = (start[0] + drag.dx, start[1] + drag.dy);
                let area = graph::marquee_rect((start[0], start[1]), current);
                state.graph.marquee = Some([area.x, area.y, area.w, area.h]);
            } else if !graph::is_click((0.0, 0.0), (drag.dx, drag.dy)) {
                state.graph.fit_mode = false;
                state.graph.zoom = base.zoom;
                state.graph.pan = (start[2] + drag.dx, start[3] + drag.dy);
            }
        }
        Phase::Up => {
            let start = drag.data_rect();
            if drag.press_mods().cmd {
                let area = graph::marquee_rect(
                    (start[0], start[1]),
                    (start[0] + drag.dx, start[1] + drag.dy),
                );
                marquee_select(state, &area, base);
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
/// wheel pans. Always consumed so the canvas never scrolls away.
fn wheel(state: &mut AppState, event: WheelEvent, base: Viewport, pane: (f32, f32)) -> bool {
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
                state.graph.fit_mode = false;
                state.graph.zoom = viewport.zoom;
                state.graph.pan = viewport.pan;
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
                    state.graph.fit_mode = false;
                    state.graph.zoom = viewport.zoom;
                    state.graph.pan = viewport.pan;
                }
            }
        }
    }
    true
}

/// Union of the visible neighbourhoods of every selected id. With connectors
/// hidden the drawn graph skips them, so a selected decision also keeps its
/// two-hop neighbours (premises/conclusions) bright.
fn selected_neighbourhood(state: &AppState, model: Option<&Model>) -> Option<BTreeSet<String>> {
    let model = model?;
    if state.selection.is_empty() {
        return None;
    }
    let hide = state.settings.hide_evaluation;
    let mut adjacency: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for edge in &model.edges {
        adjacency
            .entry(edge.from.as_str())
            .or_default()
            .insert(edge.to.as_str());
        adjacency
            .entry(edge.to.as_str())
            .or_default()
            .insert(edge.from.as_str());
    }
    let is_connector = |id: &str| {
        model
            .nodes
            .get(id)
            .is_some_and(|node| node.kind == deccy::record::Kind::Connector)
    };
    let mut union = BTreeSet::new();
    for id in state.selection.ids_in_order(&model.order) {
        union.insert(id.clone());
        let Some(direct) = adjacency.get(id.as_str()) else {
            continue;
        };
        for neighbour in direct {
            union.insert((*neighbour).to_string());
            if hide && is_connector(neighbour) {
                if let Some(second) = adjacency.get(neighbour) {
                    union.extend(second.iter().map(|id| (*id).to_string()));
                }
            }
        }
    }
    Some(union)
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

/// The diff mark for one drawn edge: an added/removed endpoint, or an added,
/// removed or repinned pin between the two ends (a merely changed endpoint
/// does not mark its edges).
fn edge_mark(result: &crate::diff_engine::DiffResult, from: &str, to: &str) -> Option<Mark> {
    let mut mark = None;
    for change in &result.graph.changed {
        for pin in &change.pins {
            let (a, b) = match pin.end() {
                deccy::diff::End::Head => (change.id.as_str(), pin.id()),
                deccy::diff::End::Tail => (pin.id(), change.id.as_str()),
            };
            if a == from && b == to {
                mark = Some(stronger(
                    mark,
                    match pin {
                        deccy::diff::PinChange::Added { .. } => Mark::Added,
                        deccy::diff::PinChange::Removed { .. } => Mark::Removed,
                        deccy::diff::PinChange::Repinned { .. } => Mark::Changed,
                    },
                ));
            }
        }
    }
    if result
        .graph
        .removed
        .iter()
        .any(|summary| summary.id == from || summary.id == to)
    {
        mark = Some(Mark::Removed);
    } else if result
        .graph
        .added
        .iter()
        .any(|summary| summary.id == from || summary.id == to)
    {
        mark = Some(stronger(mark, Mark::Added));
    }
    mark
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
