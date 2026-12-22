//! Geometry/interaction contracts and the gpui graph pane.
//!
//! The pure helpers apply `screen = world * zoom + pan`; the pane renders screen-space cards
//! over a canvas of edges. The tests below are the contract for the helpers.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use gpui::component::hover_card::HoverCard;
use gpui::base::TestSupportExt as _;
use gpui::component::menu::{ContextMenuExt, PopupMenuItem};
use gpui::component::{label::Label, ElementExt as _};
use gpui::prelude::*;
use gpui::{
    canvas, div, point, px, Anchor, AnyElement, Bounds, Context, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, PathBuilder, Pixels, Point, Rgba, ScrollDelta, ScrollEvent,
    StyleRefinement, Styled, Window,
};

use crate::layout::{Card, EdgeFlags, Rect, ZoomToFit};
use crate::model::Model;
use crate::panels::{
    card_badges, diff_edge_alpha, diff_edge_mark, diff_mark, dim_level, Filters, node_dimmed,
    search_ring, visible_neighbours, DimLevel,
};
use crate::settings::{self, GroupLayout};
use crate::theme;
use crate::view::AppView;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Viewport {
    pub pan: (f32, f32),
    pub zoom: f32,
}

/// A press/release pair is a click when it moved at most 4px (squared distance <= 16).
pub(crate) fn is_click(start: (f32, f32), end: (f32, f32)) -> bool {
    let dx = end.0 - start.0;
    let dy = end.1 - start.1;
    dx * dx + dy * dy <= 16.0
}

/// One in-progress card drag, in window pixels (screen) and world coordinates (centre).
#[derive(Debug, Clone)]
pub(crate) struct CardDrag {
    pub id: String,
    pub start_screen: (f32, f32),
    pub start_centre: (f32, f32),
    pub moved: bool,
}

/// One in-progress platform-drag marquee, in graph-pane-local coordinates.
#[derive(Debug, Clone)]
pub(crate) struct Marquee {
    pub start: (f32, f32),
    pub current: (f32, f32),
    /// Card pressed when the marquee began, toggled on release only if the press
    /// stayed within the click threshold.
    pub click_target: Option<String>,
}

/// Normalise two marquee endpoints (including reverse drags) into a positive rect.
pub(crate) fn marquee_rect(start: (f32, f32), end: (f32, f32)) -> Rect {
    let x = start.0.min(end.0);
    let y = start.1.min(end.1);
    Rect {
        x,
        y,
        w: (start.0 - end.0).abs(),
        h: (start.1 - end.1).abs(),
    }
}

/// Whether two axis-aligned rectangles overlap with positive area.
fn rects_intersect(a: &Rect, b: &Rect) -> bool {
    a.x < b.x + b.w && a.x + a.w > b.x && a.y < b.y + b.h && a.y + a.h > b.y
}

/// World centre under the cursor: screen delta divided by zoom, with a bad zoom replaced by
/// 1.0 so it cannot produce a non-finite position.
pub(crate) fn drag_centre(
    start_centre: (f32, f32),
    press: (f32, f32),
    now: (f32, f32),
    zoom: f32,
) -> (f32, f32) {
    let zoom = if zoom.is_finite() && zoom > 0.0 { zoom } else { 1.0 };
    (
        start_centre.0 + (now.0 - press.0) / zoom,
        start_centre.1 + (now.1 - press.1) / zoom,
    )
}

/// What one scroll step means: zoom by the vertical delta, or pan by both.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum ScrollIntent {
    Zoom(f32),
    Pan((f32, f32)),
}

/// Plain and `⌘` scroll zoom; `shift` or a horizontal-only swipe pans.
pub(crate) fn scroll_intent(shift: bool, delta: (f32, f32)) -> ScrollIntent {
    let (dx, dy) = delta;
    if shift || (dx != 0.0 && dy == 0.0) {
        ScrollIntent::Pan(delta)
    } else {
        ScrollIntent::Zoom(dy)
    }
}

/// Screen-space pan for one scroll step: horizontal follows the scroll direction, vertical is
/// inverted (natural scrolling), so the graph moves with the gesture.
pub(crate) fn scroll_pan(delta: (f32, f32)) -> (f32, f32) {
    (delta.0, -delta.1)
}

/// Zoom factor for one wheel step. AppKit reports deltas in "content movement" sign, so a
/// scroll away from the viewer arrives negative and must zoom in; negate before the exponent.
pub(crate) fn zoom_factor(dy: f32) -> f32 {
    1.0025f32.powf(-dy)
}

/// Manual zoom-out may shrink this fraction of the fit ratio past fit-to-pane.
/// It is relative to the current layout and pane, never a fixed absolute zoom.
const ZOOM_OUT_SLACK: f32 = 0.8;

impl Viewport {
    pub fn new() -> Viewport {
        Viewport { pan: (0., 0.), zoom: 1. }
    }

    pub fn screen(&self, world: (f32, f32)) -> (f32, f32) {
        (world.0 * self.zoom + self.pan.0, world.1 * self.zoom + self.pan.1)
    }

    #[allow(dead_code)] // pure inverse used by the contract tests and later hit-testing
    pub fn world(&self, screen: (f32, f32)) -> (f32, f32) {
        ((screen.0 - self.pan.0) / self.zoom, (screen.1 - self.pan.1) / self.zoom)
    }

    pub fn pan_by(&mut self, dx: f32, dy: f32) {
        self.pan.0 += dx;
        self.pan.1 += dy;
    }

    pub fn zoom_at(&mut self, cursor: (f32, f32), factor: f32, min_zoom: f32) {
        // `f32::clamp` passes NaN through, and a non-finite or non-positive wheel step
        // would then poison both `zoom` and `pan` through `ratio`. Ignore those steps so
        // the viewport stays finite and the world point under the cursor keeps its place.
        if !factor.is_finite() || factor <= 0.0 {
            return;
        }
        let old = self.zoom;
        // An unusable floor (non-finite or non-positive) means "no floor"; callers
        // pass 0.0 for an unbounded zoom-out.
        let min_zoom: f32 = if min_zoom.is_finite() && min_zoom > 0.0 {
            min_zoom
        } else {
            0.0
        };
        // Zooming out stops at the dynamic floor (the current fit ratio). At or below
        // it, an out-step is a no-op rather than a zoom back in; above it, clamp the
        // result to the floor. Zooming in is unbounded.
        if factor < 1.0 && old <= min_zoom {
            return;
        }
        let mut new = old * factor;
        // Ignore a step whose zoom underflows to zero or overflows to infinity.
        if !new.is_finite() || new <= 0.0 {
            return;
        }
        if factor < 1.0 && new < min_zoom {
            new = min_zoom;
        }
        let ratio = new / old;
        let pan = (
            cursor.0 - (cursor.0 - self.pan.0) * ratio,
            cursor.1 - (cursor.1 - self.pan.1) * ratio,
        );
        // The zoom itself may be finite while this pan arithmetic overflows; keep the
        // previous, valid viewport rather than storing a non-finite pan.
        if !pan.0.is_finite() || !pan.1.is_finite() {
            return;
        }
        self.pan = pan;
        self.zoom = new;
    }

    /// The raw pane-to-graph ratio that shows the whole graph: the smaller of the
    /// horizontal and vertical fits. Degenerate bounds or a pane with no usable
    /// dimension falls back to a finite positive zoom so a viewport stays valid.
    pub fn fit_zoom(bounds: &Rect, pane: (f32, f32)) -> f32 {
        let width = bounds.w.max(f32::EPSILON);
        let height = bounds.h.max(f32::EPSILON);
        let raw = (pane.0 / width).min(pane.1 / height);
        if raw.is_finite() && raw > 0.0 { raw } else { 1.0 }
    }

    /// The looser floor for manual zoom-out: a little beyond fit-to-pane
    /// (`fit_zoom * ZOOM_OUT_SLACK`), so wheel zoom-out never snaps to fit.
    /// Like `fit_zoom` it is dynamic in the layout bounds and pane size and
    /// falls back to a finite positive ratio for degenerate inputs.
    pub fn zoom_out_floor(bounds: &Rect, pane: (f32, f32)) -> f32 {
        let fit = Self::fit_zoom(bounds, pane);
        let floor = fit * ZOOM_OUT_SLACK;
        if floor.is_finite() && floor > 0.0 { floor } else { fit }
    }

    pub fn fit(bounds: &Rect, pane: (f32, f32), fit: &ZoomToFit) -> Viewport {
        // Fit shows the whole graph at the raw ratio, with no fixed floor or ceiling.
        let zoom = Self::fit_zoom(bounds, pane);
        Viewport {
            pan: (
                pane.0 * 0.5 - fit.centre.0 * zoom,
                pane.1 * 0.5 - fit.centre.1 * zoom,
            ),
            zoom,
        }
    }

    /// Same zoom, pan chosen so `rect`'s centre lands in the pane's centre.
    #[allow(dead_code)] // pure centring contract used by step-6 keys and tests
    pub fn centred_on(&self, rect: &crate::layout::Rect, pane: (f32, f32)) -> Viewport {
        let centre = rect.centre();
        Viewport {
            pan: (
                pane.0 * 0.5 - centre.0 * self.zoom,
                pane.1 * 0.5 - centre.1 * self.zoom,
            ),
            zoom: self.zoom,
        }
    }
}

/// Topmost card containing the world point; None outside every card.
#[allow(dead_code)] // pure picking contract; cards currently select via element handlers
pub fn hit_test(cards: &[Card], world: (f32, f32)) -> Option<usize> {
    cards.iter().rposition(|card| {
        let rect = card.rect;
        world.0 >= rect.x && world.0 < rect.right() && world.1 >= rect.y && world.1 < rect.bottom()
    })
}

/// The ids that stay full strength: `id` plus every node directly connected by an edge,
/// both directions.
pub fn neighbours(model: &Model, id: &str) -> BTreeSet<String> {
    let mut result = BTreeSet::new();
    result.insert(id.to_string());
    for edge in &model.edges {
        if edge.from == id || edge.to == id {
            result.insert(edge.from.clone());
            result.insert(edge.to.clone());
        }
    }
    result
}

/// Filled arrowhead at `end`, pointing from `control` toward `end`; includes the apex `end`.
pub fn arrowhead(end: (f32, f32), control: (f32, f32), size: f32) -> [(f32, f32); 3] {
    let dx = end.0 - control.0;
    let dy = end.1 - control.1;
    let length = (dx * dx + dy * dy).sqrt();
    let axis = if length > f32::EPSILON && length.is_finite() {
        (dx / length, dy / length)
    } else {
        (1., 0.)
    };
    let normal = (-axis.1, axis.0);
    let base = (end.0 - size * axis.0, end.1 - size * axis.1);
    let half = size * 0.5;
    [
        end,
        (base.0 + half * normal.0, base.1 + half * normal.1),
        (base.0 - half * normal.0, base.1 - half * normal.1),
    ]
}

// Everything the canvas needs is owned by the closures; no view or model borrow survives render.
#[derive(Clone, Debug)]
pub(crate) struct CanvasDraws {
    lanes: Vec<LaneDraw>,
    edges: Vec<EdgeDraw>,
    ghosts: Vec<GhostDraw>,
    rings: Vec<RingDraw>,
    zoom: f32,
}

/// Every input the `CanvasDraws` computation in `render_pane` reads, captured so a
/// redraw with unchanged inputs reuses the cached draws instead of recomputing them:
/// `layout_rev` covers the layout/model (every model mutation funnels through
/// `rebuild_layout`), the viewport covers screen-space geometry and zoom-scaled widths,
/// selection/`hide_connectors` cover the highlighted neighbourhood, the search query and
/// the full filter set cover generic dimming, `node_colors` covers the lane colours
/// derived from `view.settings.node_colors` via `lane_color_for` (which can change
/// without a `layout_rev` bump), and the diff fields cover the overlay
/// marks, edge alpha and removed-edge/ghost strokes. `card_drag` only affects card paint
/// order, so it is deliberately not an input.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct CanvasCacheKey {
    layout_rev: u64,
    viewport: Viewport,
    selected: Option<String>,
    selection: Vec<String>,
    hide_connectors: bool,
    group_by_type: bool,
    group_layout: GroupLayout,
    search_query: String,
    filters: Filters,
    diff_overlay: bool,
    diff_generation: u64,
    diff_result_ptr: usize,
    node_colors: BTreeMap<String, String>,
}

#[derive(Clone, Debug)]
struct EdgeDraw {
    start: (f32, f32),
    c1: (f32, f32),
    c2: (f32, f32),
    end: (f32, f32),
    /// Screen-space orthogonal polyline for grouped edges; empty for flow edges.
    path: Vec<(f32, f32)>,
    color: Rgba,
    width: f32, dashed: bool,
    arrow: Option<[(f32, f32); 3]>,
}

#[derive(Clone, Copy, Debug)]
struct LaneDraw {
    rect: Rect,
    fill: Rgba,
    border: Rgba,
}

#[derive(Clone, Copy, Debug)]
struct GhostDraw {
    rect: Rect,
    color: Rgba,
    width: f32,
}

#[derive(Clone, Copy, Debug)]
struct RingDraw {
    rect: Rect,
    color: Rgba,
    width: f32,
}

/// The solid ring/edge colour for a diff mark: green added, amber changed, red removed.
pub(crate) fn ring_color(mark: Option<crate::diff_engine::Mark>) -> Option<gpui::Rgba> {
    match mark {
        Some(crate::diff_engine::Mark::Added) => Some(*theme::OK),
        Some(crate::diff_engine::Mark::Changed) => Some(*theme::WARN),
        Some(crate::diff_engine::Mark::Removed) => Some(*theme::DANGER),
        None => None,
    }
}

fn fx(value: Pixels) -> f32 {
    f32::from(value)
}

fn fy(value: Pixels) -> f32 {
    f32::from(value)
}

fn at(world: (f32, f32), origin: Point<Pixels>) -> Point<Pixels> {
    origin + point(px(world.0), px(world.1))
}

/// Union of the visible neighbourhoods of every selected id; `None` when nothing is
/// selected so callers keep the no-selection dimming path unchanged.
fn selected_neighbourhood(
    model: &Model,
    selected_ids: &[String],
    hide_connectors: bool,
) -> Option<BTreeSet<String>> {
    if selected_ids.is_empty() {
        return None;
    }
    let mut union = BTreeSet::new();
    for selected in selected_ids {
        union.extend(visible_neighbours(model, selected, hide_connectors));
    }
    Some(union)
}

fn screen_rect(rect: &Rect, viewport: &Viewport) -> Rect {
    let (x, y) = viewport.screen((rect.x, rect.y));
    Rect {
        x,
        y,
        w: rect.w * viewport.zoom,
        h: rect.h * viewport.zoom,
    }
}

pub(crate) fn edge_color_flags(flags: EdgeFlags, dim: bool) -> Rgba {
    let mut color = if flags.cycle || flags.dangling {
        *theme::DANGER
    } else if flags.stale {
        *theme::WARN
    } else if flags.unpinned {
        *theme::MUTED
    } else {
        *theme::EDGE
    };
    if dim {
        color.a *= 0.5;
    }
    color
}

/// The pane-local point a zoom should anchor on: the cursor when it lies inside the
/// half-open pane rect `[0,w)x[0,h)`, otherwise the pane centre. A degenerate or
/// non-finite pane has no centre worth trusting and anchors on the origin.
fn zoom_anchor(cursor: (f32, f32), pane: (f32, f32)) -> (f32, f32) {
    if !pane.0.is_finite() || !pane.1.is_finite() || pane.0 <= 0. || pane.1 <= 0. {
        return (0., 0.);
    }
    if cursor.0.is_finite()
        && cursor.1.is_finite()
        && cursor.0 >= 0.
        && cursor.1 >= 0.
        && cursor.0 < pane.0
        && cursor.1 < pane.1
    {
        return cursor;
    }
    (pane.0 * 0.5, pane.1 * 0.5)
}

/// One finding as a short human phrase with no ids in it: known codes map to their
/// phrase, and anything else falls back to the finding's own line with id tokens
/// stripped out. Real finding lines can embed full 32-char deccy ids (reverse-hex
/// alphabet `k..z` plus digits, not hex), `<id>.json` node filenames, and 64-char
/// hex digests, so the fallback strips all of those as well as the older short
/// (8-char) hex id forms. The fallback also drops any whitespace-delimited token
/// containing a >=32-char run of the deccy alphabet or a >=64-char hex run
/// anywhere inside it (e.g. `store/<id>`, `rationale/<id>.md`, `id=<id>`,
/// `sha256:<64hex>`), while preserving the older whole-token short-hex stripping.
fn hover_finding_label(code: &str, line: &str) -> String {
    match code {
        "no-rationale" => "No rationale".to_string(),
        "missing-rationale" => "Missing rationale".to_string(),
        "missing_rationale" => "Missing rationale".to_string(),
        "missing-claim" => "Missing claim".to_string(),
        "collision" => "Collision".to_string(),
        "conflicted" => "Conflicted".to_string(),
        "broken" => "Broken".to_string(),
        "stale" => "Stale pin".to_string(),
        "drift" => "Drifted claim".to_string(),
        "unpinned" => "Unpinned".to_string(),
        "dangling" => "Dangling pin".to_string(),
        "cycle" => "In a cycle".to_string(),
        "orphan" => "Orphan".to_string(),
        _ => {
            let is_deccy_id = |core: &str| {
                core.len() == 32
                    && core
                        .bytes()
                        .all(|b| b.is_ascii_digit() || (b'k'..=b'z').contains(&b))
            };
            let has_long_deccy_run = |token: &str| {
                let mut run = 0usize;
                token.bytes().any(|b| {
                    if b.is_ascii_digit() || (b'k'..=b'z').contains(&b) {
                        run += 1;
                        run >= 32
                    } else {
                        run = 0;
                        false
                    }
                })
            };
            let has_long_hex_run = |token: &str| {
                let mut run = 0usize;
                token.bytes().any(|b| {
                    if b.is_ascii_digit()
                        || (b'a'..=b'f').contains(&b)
                        || (b'A'..=b'F').contains(&b)
                    {
                        run += 1;
                        run >= 64
                    } else {
                        run = 0;
                        false
                    }
                })
            };
            let is_id_token = |token: &str| {
                if has_long_deccy_run(token) || has_long_hex_run(token) {
                    return true;
                }
                let core = token.trim_matches(|c| {
                    matches!(
                        c,
                        ',' | '.' | ';' | ':' | '(' | ')' | '[' | ']' | '{' | '}' | '"' | '\''
                    )
                });
                // `<id>.json` node filenames (possibly behind a path prefix).
                let file = core.rsplit('/').next().unwrap_or(core);
                if let Some(stem) = file.strip_suffix(".json") {
                    if is_deccy_id(stem)
                        || ((8..=64).contains(&stem.len())
                            && stem.chars().all(|c| c.is_ascii_hexdigit()))
                    {
                        return true;
                    }
                }
                is_deccy_id(core)
                    // Short and full hex ids (8..=32 chars), kept from before.
                    || ((8..=32).contains(&core.len())
                        && core.chars().all(|c| c.is_ascii_hexdigit()))
                    // 64-char hex digests.
                    || (core.len() == 64 && core.chars().all(|c| c.is_ascii_hexdigit()))
            };
            let cleaned = line
                .split_whitespace()
                .filter(|token| !is_id_token(token))
                .collect::<Vec<_>>()
                .join(" ")
                .trim()
                .to_string();
            if cleaned.is_empty() {
                code.to_string()
            } else {
                cleaned
            }
        }
    }
}

impl AppView {
    pub(crate) fn select(&mut self, id: String, cx: &mut Context<Self>) {
        if self.hide_connectors && self.model.as_ref().and_then(|model| model.nodes.get(&id))
            .is_some_and(|node| node.kind == deccy::record::Kind::Connector)
        {
            return;
        }
        // Only real nodes of the displayed visible order are selectable: unknown ids,
        // ghosts and hidden connectors are no-ops that preserve the current selection.
        let order = self.visible_order();
        if !order.iter().any(|item| item == &id) {
            return;
        }
        self.clear_agent_composer_error();
        self.sync_selection_from_selected();
        self.selection.select_only(&id, &order);
        self.selected = self.selection.primary.clone();
        self.refresh_extras(cx);
        cx.notify();
    }

    /// Convert a window-space event position into graph-pane-local coordinates.
    fn pane_local_point(&self, position: Point<Pixels>) -> (f32, f32) {
        match self.graph_pane_bounds {
            Some(bounds) => (
                fx(position.x) - fx(bounds.origin.x),
                fy(position.y) - fy(bounds.origin.y),
            ),
            None => (fx(position.x), fy(position.y)),
        }
    }

    /// Finish an in-progress marquee at the release position: a click toggles the
    /// pressed card (or does nothing on empty canvas); a drag unions every visible
    /// real card intersecting the normalized marquee rect.
    fn finish_marquee(
        &mut self,
        marquee: Marquee,
        end_window: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        // Diff mode is read-only for selection: a stale or delayed release must never
        // add a working-tree marquee selection while a comparison is displayed.
        if self.diff.is_some() {
            cx.notify();
            return;
        }
        let end = self.pane_local_point(end_window);
        if is_click(marquee.start, end) {
            if let Some(id) = marquee.click_target {
                self.select_toggle(id, cx);
            } else {
                cx.notify();
            }
            return;
        }
        let area = marquee_rect(marquee.start, end);
        let hits: Vec<String> = self
            .layout
            .as_ref()
            .map(|layout| {
                layout
                    .cards
                    .iter()
                    .filter(|card| {
                        !card.ghost
                            && rects_intersect(&screen_rect(&card.rect, &self.viewport), &area)
                    })
                    .map(|card| card.id.clone())
                    .collect()
            })
            .unwrap_or_default();
        self.sync_selection_from_selected();
        let order = self.visible_order();
        if !hits.iter().any(|id| order.contains(id)) {
            cx.notify();
            return;
        }
        self.clear_agent_composer_error();
        let before = self.selected.clone();
        self.selection.add_many(&hits, &order);
        self.selected = self.selection.primary.clone();
        if self.selected.is_none() {
            self.clear_extras();
        } else if self.selected != before {
            self.refresh_extras(cx);
        }
        cx.notify();
    }

    /// Plain scroll zooms at the cursor; `shift` or horizontal-only scroll pans.
    fn on_scroll(&mut self, event: &ScrollEvent, window: &mut Window, cx: &mut Context<Self>) {
        let before = self.viewport;
        const LINE_PX: f32 = 12.0;
        let (dx, dy) = match event.delta {
            ScrollDelta::Pixels(delta) => (fx(delta.x), fy(delta.y)),
            ScrollDelta::Lines(delta) => (delta.x * LINE_PX, delta.y * LINE_PX),
        };
        let (local, pane_wh) = match self.graph_pane_bounds {
            Some(bounds) => (
                (
                    fx(event.position.x) - fx(bounds.origin.x),
                    fy(event.position.y) - fy(bounds.origin.y),
                ),
                (fx(bounds.size.width), fy(bounds.size.height)),
            ),
            None => (
                (
                    fx(event.position.x),
                    fy(event.position.y) - theme::TOOLBAR_H,
                ),
                self.pane_size(window, cx),
            ),
        };
        match scroll_intent(event.modifiers.shift, (dx, dy)) {
            ScrollIntent::Pan((dx, dy)) => {
                let (px, py) = scroll_pan((dx, dy));
                self.viewport.pan_by(px, py);
            }
            ScrollIntent::Zoom(dy) => {
                let factor = zoom_factor(dy);
                // Validate the wheel factor first: an infinite delta underflows to
                // 0 and a NaN delta is NaN. Ignoring the whole step keeps the
                // viewport untouched.
                if factor.is_finite() && factor > 0.0 {
                    let anchor = zoom_anchor(local, pane_wh);
                    // The floor comes from the CURRENT layout and measured pane, so
                    // it tracks layout mode and resizing. Without a layout there is
                    // no fit-derived floor and zoom-out stays unbounded.
                    let floor = match self.layout.as_ref() {
                        Some(layout) => Viewport::zoom_out_floor(&layout.bounds, pane_wh),
                        None => 0.0,
                    };
                    // One cursor-anchored step: zoom_at clamps zoom-out at the
                    // floor (no-op at or below it) and leaves zoom-in unbounded.
                    self.viewport.zoom_at(anchor, factor, floor);
                }
            }
        }
        if self.viewport != before {
            cx.notify();
        }
    }
}

fn paint_canvas(bounds: Bounds<Pixels>, draws: Arc<CanvasDraws>, window: &mut Window) {
    let origin = bounds.origin;
    let dash = [px(theme::scale(6., draws.zoom)), px(theme::scale(4., draws.zoom))];
    // Lanes paint first, behind edges and ghosts, as a subtle fill and border.
    for lane in &draws.lanes {
        let rect = lane.rect;
        let mut fill_builder = PathBuilder::fill();
        fill_builder.move_to(at((rect.x, rect.y), origin));
        fill_builder.line_to(at((rect.right(), rect.y), origin));
        fill_builder.line_to(at((rect.right(), rect.bottom()), origin));
        fill_builder.line_to(at((rect.x, rect.bottom()), origin));
        fill_builder.close();
        if let Ok(path) = fill_builder.build() {
            window.paint_path(path, lane.fill);
        }
        let mut border_builder = PathBuilder::stroke(px(theme::scale(1., draws.zoom)));
        border_builder.move_to(at((rect.x, rect.y), origin));
        border_builder.line_to(at((rect.right(), rect.y), origin));
        border_builder.line_to(at((rect.right(), rect.bottom()), origin));
        border_builder.line_to(at((rect.x, rect.bottom()), origin));
        border_builder.close();
        if let Ok(path) = border_builder.build() {
            window.paint_path(path, lane.border);
        }
    }
    for edge in &draws.edges {
        let mut builder = PathBuilder::stroke(px(edge.width));
        if edge.dashed {
            builder = builder.dash_array(&dash);
        }
        if edge.path.is_empty() {
            builder.move_to(at(edge.start, origin));
            builder.cubic_bezier_to(
                at(edge.end, origin),
                at(edge.c1, origin),
                at(edge.c2, origin),
            );
        } else {
            builder.move_to(at(edge.path[0], origin));
            for point in &edge.path[1..] {
                builder.line_to(at(*point, origin));
            }
        }
        if let Ok(path) = builder.build() {
            window.paint_path(path, edge.color);
        }
        if let Some(triangle) = edge.arrow {
            let mut arrow = PathBuilder::fill();
            arrow.move_to(at(triangle[0], origin));
            arrow.line_to(at(triangle[1], origin));
            arrow.line_to(at(triangle[2], origin));
            arrow.close();
            if let Ok(path) = arrow.build() {
                window.paint_path(path, edge.color);
            }
        }
    }
    for ghost in &draws.ghosts {
        let builder = rounded_rect_path(
            origin,
            ghost.rect,
            theme::scale(4., draws.zoom),
            PathBuilder::stroke(px(ghost.width)).dash_array(&dash),
        );
        if let Ok(path) = builder.build() {
            window.paint_path(path, ghost.color);
        }
    }
    for ring in &draws.rings {
        let builder = rounded_rect_path(
            origin,
            ring.rect,
            theme::scale(4., draws.zoom),
            PathBuilder::stroke(px(ring.width)),
        );
        if let Ok(path) = builder.build() {
            window.paint_path(path, ring.color);
        }
    }
}

/// A rounded-rect stroke path around `rect` in screen space, used for both the
/// dashed ghost outline and the solid diff card rings.
fn rounded_rect_path(
    origin: Point<Pixels>,
    rect: Rect,
    radius: f32,
    mut builder: PathBuilder,
) -> PathBuilder {
    let left = rect.x;
    let top = rect.y;
    let right = rect.right();
    let bottom = rect.bottom();
    builder.move_to(at((left + radius, top), origin));
    builder.line_to(at((right - radius, top), origin));
    builder.curve_to(at((right, top + radius), origin), at((right, top), origin));
    builder.line_to(at((right, bottom - radius), origin));
    builder.curve_to(
        at((right - radius, bottom), origin),
        at((right, bottom), origin),
    );
    builder.line_to(at((left + radius, bottom), origin));
    builder.curve_to(at((left, bottom - radius), origin), at((left, bottom), origin));
    builder.line_to(at((left, top + radius), origin));
    builder.curve_to(at((left + radius, top), origin), at((left, top), origin));
    builder.close();
    builder
}

/// Parse a configured `#rrggbb` colour into an opaque gpui colour.
fn rgba_from_hex(hex: &str) -> Option<Rgba> {
    let (red, green, blue) = settings::hex_to_rgb(hex)?;
    Some(Rgba {
        r: f32::from(red) / 255.0,
        g: f32::from(green) / 255.0,
        b: f32::from(blue) / 255.0,
        a: 1.0,
    })
}

/// A lane's colour: its type's configured `nodeColors` colour when valid,
/// otherwise the muted fallback (untyped lanes and missing/invalid colours).
fn lane_color_for(
    settings: &crate::settings::Settings,
    lane: &crate::layout::Lane,
) -> Rgba {
    lane.kind_type
        .as_deref()
        .and_then(|kind_type| settings::color_for(settings, kind_type))
        .and_then(rgba_from_hex)
        .unwrap_or(*theme::MUTED)
}

/// Popover data copied out of a `VisNode` while it is borrowed, so the HoverCard
/// content builder can own it.
struct CardHoverDetails {
    kind: String,
    kind_type: String,
    title: String,
    findings: Vec<String>,
    finding_total: usize,
    more_findings: String,
    badges: Vec<(String, Rgba)>,
    diff_summary: String,
}

/// Render the center pane. The caller keeps refusal/empty states in the same slot.
pub(crate) fn render_pane(
    view: &mut AppView,
    window: &mut Window,
    cx: &mut Context<AppView>,
) -> AnyElement {
    if view.fit_pending {
        if view.fit_hold {
            // A fit asked for from outside a render frames the change that asked for it: this
            // frame paints the new layout and the fit lands on the next one. Wake that frame
            // without dirtying this one, so nothing is drawn twice for the same change.
            view.fit_hold = false;
            let this = cx.entity();
            window.on_next_frame(move |_, cx| {
                let _ = this.update(cx, |view, cx| {
                    if view.fit_pending {
                        cx.notify();
                    }
                });
            });
        } else if view.panes.read(cx).sizes().len() < 2 {
            // Panel slots are registered during the first prepaint. Until then the measured
            // sizes are empty; ask for a few more frames instead of fitting against zero
            // width. The retry budget lives on the view and is re-checked inside the deferred
            // callback, so a slot that never registers cannot notify itself forever.
            if view.fit_deferrals < 2 {
                view.fit_deferrals += 1;
                let attempt = view.fit_deferrals;
                let this = cx.entity();
                window.defer(cx, move |_, cx| {
                    let _ = this.update(cx, |view, cx| {
                        if view.fit_pending
                            && view.fit_deferrals == attempt
                            && view.panes.read(cx).sizes().len() < 2
                        {
                            cx.notify();
                        }
                    });
                });
            }
        } else {
            view.fit_deferrals = 0;
            if let Some(layout) = view.layout.as_ref() {
                view.viewport = Viewport::fit(
                    &layout.bounds,
                    AppView::pane_size(view, window, cx),
                    &layout.zoom_to_fit,
                );
                view.fit_pending = false;
            }
        }
    }

    let (Some(model), Some(layout)) = (view.model.as_ref(), view.layout.as_ref()) else {
        return div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .child(
                Label::new("no graph")
                    .text_size(px(theme::TEXT_SMALL))
                    .text_color(*theme::MUTED),
            )
            .into_any_element();
    };

    let viewport = view.viewport;
    let zoom = viewport.zoom;
    let selected_ids = view.selected_ids();
    let cache_key = CanvasCacheKey {
        layout_rev: view.layout_rev,
        viewport,
        selected: view.selected.clone(),
        selection: selected_ids.clone(),
        hide_connectors: view.hide_connectors,
        group_by_type: view.group_by_type,
        group_layout: view.group_layout,
        search_query: view.search.query.clone(),
        filters: view.filters,
        diff_overlay: view.lens_diff().is_some_and(|diff| diff.overlay),
        diff_generation: view.lens_diff().map_or(0, |diff| diff.generation),
        diff_result_ptr: view
            .lens_diff()
            .and_then(|diff| diff.result.as_ref())
            .map_or(0, |result| std::rc::Rc::as_ptr(result) as usize),
        node_colors: view.settings.node_colors.clone(),
    };
    let cached_hit = view
        .canvas_draws_cache
        .as_ref()
        .filter(|(key, _arc)| *key == cache_key)
        .map(|(_key, arc)| arc.clone());
    let draws: Arc<CanvasDraws> = if let Some(cached) = cached_hit {
        cached
    } else {
        let highlighted =
            selected_neighbourhood(model, &selected_ids, view.hide_connectors);
        let has_selection = !selected_ids.is_empty();
        let arrow_size = theme::scale(9., zoom);
        let edge_width = theme::scale(1.4, zoom);
        let ghost_width = theme::scale(1., zoom);
        let diff_overlay_answered = view
            .lens_diff()
            .is_some_and(|diff| diff.overlay && diff.result.is_some());
        let mut edges = Vec::new();
        for geometry in &layout.edges {
            let flags = geometry.flags;
            let dim = highlighted.as_ref().map_or(false, |set| {
                !set.contains(&geometry.from) && !set.contains(&geometry.to)
            });
            // A diff-marked edge is what the overlay is pointing at: solid, thick and
            // in its mark colour, whatever its own derived flags say.
            let edge_diff_mark = diff_edge_mark(view, &geometry.from, &geometry.to);
            let edge_alpha = diff_edge_alpha(view, &geometry.from, &geometry.to);
            debug_assert!(
                edge_alpha == 1.0
                    || edge_alpha == theme::DIFF_EDGE_DIM_ALPHA
                    || edge_alpha == theme::DIFF_EDGE_ONE_MARKED_ALPHA
            );
            let selected_outside_edge = edge_diff_mark.is_none()
                && has_selection
                && (dim_level(view, model, &geometry.from) == DimLevel::DiffDim
                    || dim_level(view, model, &geometry.to) == DimLevel::DiffDim);
            let mut edge_color = if let Some(mark_color) = ring_color(edge_diff_mark) {
                mark_color
            } else {
                edge_color_flags(flags, dim && !selected_outside_edge)
            };
            if diff_overlay_answered
                && edge_diff_mark.is_none()
                && flags.stale
                && !flags.cycle
                && !flags.dangling
            {
                // Amber means exclusively changed in diff view: a stale edge loses
                // its WARN tint under the overlay and renders slate, keeping the
                // dim alpha `edge_color_flags` already applied.
                let slate = *theme::EDGE;
                edge_color.r = slate.r;
                edge_color.g = slate.g;
                edge_color.b = slate.b;
            }
            edge_color.a *= if selected_outside_edge {
                theme::DIFF_EDGE_DIM_ALPHA.min(edge_alpha)
            } else {
                edge_alpha
            };
            let screen_path: Vec<(f32, f32)> = geometry
                .path
                .iter()
                .map(|point| viewport.screen(*point))
                .collect();
            // Final tangent: the grouped polyline's penultimate point when a
            // path exists, otherwise the flow cubic's c2. Both name the same
            // incoming direction at the target.
            let arrow_control = if screen_path.len() >= 2 {
                screen_path[screen_path.len() - 2]
            } else {
                viewport.screen(geometry.c2)
            };
            let this_edge_width = if diff_overlay_answered && edge_diff_mark.is_some() {
                theme::scale(2.2, zoom)
            } else {
                edge_width
            };
            edges.push(EdgeDraw {
                start: viewport.screen(geometry.start),
                c1: viewport.screen(geometry.c1),
                c2: viewport.screen(geometry.c2),
                end: viewport.screen(geometry.end),
                path: screen_path,
                color: edge_color,
                width: this_edge_width,
                dashed: if edge_diff_mark.is_some() { false } else { flags.unpinned || flags.dangling || flags.stale },
                // Every edge gets a head, including back edges: the final
                // tangent is the local travel direction even where a loop
                // bends backwards.
                arrow: Some(arrowhead(
                    viewport.screen(geometry.end),
                    arrow_control,
                    arrow_size,
                )),
            });
        }

        let mut ghosts = Vec::new();
        let mut rings = Vec::new();
        for card in &layout.cards {
            if card.ghost {
                let mut color = *theme::DANGER;
                if dim_level(view, model, &card.id) == DimLevel::DiffDim {
                    color.a *= theme::DIFF_DIM_OPACITY;
                } else if node_dimmed(view, model, &card.id) {
                    color.a *= 0.55;
                }
                ghosts.push(GhostDraw {
                    rect: screen_rect(&card.rect, &viewport),
                    color,
                    width: ghost_width,
                });
            }
            // A marked real card gets a solid outer ring in its mark colour; an
            // unmarked card gets no ring at all.
            if !card.ghost {
                if let Some(mark) = diff_mark(view, &card.id) {
                    if let Some(color) = ring_color(Some(mark)) {
                        let mut ring_rect = screen_rect(&card.rect, &viewport);
                        ring_rect.x -= 3.0;
                        ring_rect.y -= 3.0;
                        ring_rect.w += 6.0;
                        ring_rect.h += 6.0;
                        rings.push(RingDraw {
                            rect: ring_rect,
                            color,
                            width: theme::scale(2.2, zoom).max(1.5),
                        });
                    }
                }
            }
        }
        let mut lanes = Vec::new();
        for lane in &layout.lanes {
            let lane_color = lane_color_for(&view.settings, lane);
            let mut fill = lane_color;
            fill.a = 0.08;
            let mut border = lane_color;
            border.a = 0.35;
            lanes.push(LaneDraw {
                rect: screen_rect(&lane.rect, &viewport),
                fill,
                border,
            });
        }
        let draws = CanvasDraws {
            lanes,
            edges,
            ghosts,
            rings,
            zoom,
        };
        let computed: Arc<CanvasDraws> = Arc::new(draws);
        view.canvas_draws_cache = Some((cache_key, computed.clone()));
        computed
    };
    let canvas = canvas(
        move |_bounds, _window, _cx| draws.clone(),
        move |bounds, draws, window, _cx| paint_canvas(bounds, draws, window),
    );

    let mut surface = div()
        .relative()
        .size_full()
        .overflow_hidden()
        .child(canvas.absolute().inset_0());

    // Non-interactive lane headers: the type name plus member count, coloured
    // from the type's configured colour with a muted fallback. They carry no
    // mouse handlers, so they never block clicks, card presses or panning,
    // and they paint below the cards.
    for lane in &layout.lanes {
        let header_rect = screen_rect(&lane.header, &viewport);
        let lane_color = lane_color_for(&view.settings, lane);
        let header_label = format!("{} \u{b7} {}", lane.label, lane.members.len());
        surface = surface.child(
            div()
                .absolute()
                .left(px(header_rect.x))
                .top(px(header_rect.y))
                .w(px(header_rect.w))
                .h(px(header_rect.h))
                .overflow_hidden()
                .child(
                    Label::new(header_label)
                        .text_size(px(theme::scale(theme::TEXT_SMALL, zoom)))
                        .text_color(lane_color)
                        .line_clamp(1),
                ),
        );
    }

    // Stable sort keeps the store order everywhere except that the dragged card paints last.
    let mut cards: Vec<&Card> = layout.cards.iter().collect();
    cards.sort_by_key(|card| {
        view.card_drag
            .as_ref()
            .is_some_and(|drag| drag.id == card.id)
    });

    // Distinct history versions per node, computed once for the whole pane: a
    // node with two or more versions paints a stack badge on its card.
    let history_stacks: BTreeMap<String, usize> = {
        let dag = view.history.dag();
        let state = view.history.contributed_state(&dag);
        state
            .stacks()
            .filter_map(|stack| {
                let count = stack.len();
                (count >= 2).then(|| (stack.node().to_string(), count))
            })
            .collect()
    };

    for card in cards {
        let rect = screen_rect(&card.rect, &viewport);
        let left = px(rect.x);
        let top = px(rect.y);
        let width = px(rect.w);
        let height = px(rect.h);
        let padding = px(theme::scale(6., zoom));
        let gap = px(theme::scale(6., zoom));
        let mono = px(theme::scale(theme::TEXT_MONO, zoom));
        let small = px(theme::scale(theme::TEXT_SMALL, zoom));
        let line = px(theme::scale(theme::TEXT_BASE, zoom));
        let custom_hex = model.nodes.get(&card.id).and_then(|node| settings::color_for(&view.settings, &node.kind_type));
        let custom_color = custom_hex.and_then(rgba_from_hex);
        let custom_border = custom_color.map(|color| Rgba {
            r: color.r * 0.75,
            g: color.g * 0.75,
            b: color.b * 0.75,
            a: color.a,
        });
        let contrast = rgba_from_hex(settings::contrast_text(custom_hex.unwrap_or("")))
            .unwrap_or(*theme::TEXT);
        let mut element = div()
            .size_full()
            .p(padding)
            .rounded(px(theme::scale(4., zoom)))
            .bg(custom_color.unwrap_or(*theme::PANEL))
            .border_1()
            .border_color(custom_border.unwrap_or(*theme::BORDER))
            .overflow_hidden();

        if card.ghost {
            // No node to summarise: ghosts keep their own absolute geometry and no hover card.
            element = element.absolute().left(left).top(top).w(width).h(height);
            let short = model
                .ghosts
                .get(&card.id)
                .map_or_else(|| card.id.chars().take(8).collect::<String>(), |g| g.short.clone());
            element = element.child(
                div()
                    .font_family("Menlo")
                    .text_size(mono)
                    .text_color(*theme::DANGER)
                    .child(short),
            );
            element = element.child(
                Label::new("missing")
                    .id(format!("ghost-missing-{}", card.id))
                    .text_size(small)
                    .line_height(line)
                    .text_color(*theme::MUTED),
            );
            if dim_level(view, model, &card.id) == DimLevel::DiffDim {
                element = element.opacity(theme::DIFF_DIM_OPACITY);
            } else if node_dimmed(view, model, &card.id) {
                element = element.opacity(0.55);
            }
            element = element.hover(|style| style.border_color(*theme::ACCENT));
            surface = surface.child(element);
            continue;
        }

        let Some(node) = model.nodes.get(&card.id) else {
            continue;
        };
        // Pin the real card to its layout height. The HoverCard wrapper pins
        // width/height on its outer container, but the inner trigger is
        // auto-height, so the card's full-size height would otherwise resolve
        // to its content height and shrink between idle and pressed/dragging.
        // (Ghosts already pin their height in their own branch above.)
        element = element.h(height);
        // Copy the popover data while `node` is borrowed: the content builder is 'static.
        // Capture the geometry before the card's own `top` row shadows that name.
        let hover_left = left;
        let hover_top = top;
        let hover_width = width;
        let hover_height = height;
        // Dedupe labels first (full list, first occurrence wins), then take the
        // first three for display: the header total and the "more" count are
        // over distinct labels, so e.g. four stale pins read as one finding.
        let mut seen: Vec<String> = Vec::new();
        for finding in node.findings.iter().filter_map(|index| model.findings.get(*index)) {
            let label = hover_finding_label(&finding.code, &finding.line);
            if !seen.contains(&label) {
                seen.push(label);
            }
        }
        let finding_total = seen.len();
        let hover_node = CardHoverDetails {
            kind: format!("{:?}", node.kind).to_lowercase(),
            kind_type: node.kind_type.clone(),
            title: node.title.clone(),
            more_findings: if finding_total > 3 {
                let more = finding_total - 3;
                if more == 1 {
                    "1 more finding".to_string()
                } else {
                    format!("{} more findings", more)
                }
            } else {
                String::new()
            },
            findings: seen.into_iter().take(3).collect::<Vec<_>>(),
            finding_total,
            badges: Vec::new(),
            diff_summary: String::new(),
        };
        let selected = view.is_selected(&card.id);
        if selected || search_ring(view, model, &card.id) {
            element = element.border_2().border_color(*theme::ACCENT);
        }
        // Stale pins and drifted claims tint the border outside diff mode, without
        // overriding the selection/search accent above; under an answered overlay
        // amber means exclusively changed, so this tint is suppressed there.
        let diff_overlay_answered = view
            .lens_diff()
            .is_some_and(|diff| diff.overlay && diff.result.is_some());
        let badges = card_badges(node);
        if !selected && !search_ring(view, model, &card.id) && !diff_overlay_answered && !badges.is_empty() {
            element = element.border_color(*theme::WARN);
        }
        // The mark is carried by the canvas ring around the card; a removed card's
        // title stays in its removal red here on the face.
        let mark = diff_mark(view, &card.id);
        let title_color = match mark {
            Some(crate::diff_engine::Mark::Removed) => *theme::DANGER,
            _ if custom_color.is_some() => contrast,
            _ => *theme::TEXT,
        };
        if dim_level(view, model, &card.id) == DimLevel::DiffDim {
            element = element.opacity(theme::DIFF_DIM_OPACITY);
        } else if node_dimmed(view, model, &card.id) {
            element = element.opacity(0.55);
        }
        element = element.hover(|style| style.border_color(*theme::ACCENT));
        let id = card.id.clone();
        let drag_rect = card.rect;
        element = element.on_mouse_down(
            MouseButton::Left,
            cx.listener(move |view, event: &MouseDownEvent, _window, cx| {
                let start_screen = (fx(event.position.x), fy(event.position.y));
                let rect = drag_rect;
                let start_centre = rect.centre();
                view.search.active = false;
                view.filters_open = false;
                view.terminal_focused = false;
                let modifier_click = event.modifiers.platform || event.modifiers.shift;
                view.marquee = None;
                if event.modifiers.platform {
                    if view.diff.is_some() {
                        view.select_toggle(id.clone(), cx);
                    } else {
                        let local = view.pane_local_point(event.position);
                        view.card_drag = None;
                        view.drag = None;
                        view.marquee = Some(Marquee {
                            start: local,
                            current: local,
                            click_target: Some(id.clone()),
                        });
                    }
                } else if event.modifiers.shift {
                    view.select_extend(id.clone(), cx);
                } else {
                    view.select(id.clone(), cx);
                }
                if !modifier_click && !view.group_by_type {
                    view.card_drag = Some(CardDrag {
                        id: id.clone(),
                        start_screen,
                        start_centre,
                        moved: false,
                    });
                }
                cx.stop_propagation();
                cx.notify();
            }),
        );
        let mut top = div()
            .flex()
            .items_center()
            .gap(gap)
            .child(
                div()
                    .font_family("Menlo")
                    .text_size(mono)
                    .text_color(if custom_color.is_some() { contrast } else { *theme::MUTED })
                    .child(node.short.clone()),
            );
        if crate::expansion::is_expandable(model, &card.id) && view.diff.is_none() {
            let toggle_id = card.id.clone();
            let sign = if view.expansion.is_expanded(&card.id) { "-" } else { "+" };
            top = top.child(
                div()
                    .id(format!("expand-toggle:{}", card.id))
                    .on_mouse_down(MouseButton::Left, cx.listener(move |view, _event: &MouseDownEvent, _window, cx| {
                        view.toggle_expansion(&toggle_id, cx);
                        cx.stop_propagation();
                    }))
                    .ml_auto()
                    .w(px(theme::scale(24., zoom)))
                    .h(px(theme::scale(24., zoom)))
                    .rounded(px(theme::scale(12., zoom)))
                    .bg(custom_color.unwrap_or(*theme::BACKGROUND))
                    .border_1()
                    .border_color(if custom_color.is_some() { contrast } else { *theme::BORDER })
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(theme::scale(theme::TEXT_LARGE, zoom)))
                    .text_color(if custom_color.is_some() { contrast } else { *theme::TEXT })
                    .child(sign.to_string()),
            );
        }
        element = element.child(top);
        // The card's full title and warnings are clipped on the graph; carry them here.
        let mut hover_node = hover_node;
        hover_node.badges = badges.clone();
        hover_node.diff_summary = match mark {
            Some(crate::diff_engine::Mark::Added) => {
                format!("added {} \u{00b7} {}", hover_node.kind, hover_node.kind_type)
            }
            Some(crate::diff_engine::Mark::Removed) => {
                format!("removed {} \u{00b7} {}", hover_node.kind, hover_node.kind_type)
            }
            Some(crate::diff_engine::Mark::Changed) => {
                let summary = view
                    .lens_diff()
                    .and_then(|diff| diff.result.as_ref())
                    .and_then(|result| {
                        result
                            .graph
                            .changed
                            .iter()
                            .find(|change| change.id == card.id)
                    })
                    .map(crate::diff_view::summarize);
                match summary {
                    Some(text) if !text.is_empty() => format!("changed: {text}"),
                    _ => "changed".to_string(),
                }
            }
            None => String::new(),
        };
        // Identical warnings were already deduped (full list, first occurrence
        // wins) when the hover details were built above, before `.take(3)`.
        element = element.child(
            div()
                .text_size(small)
                .line_height(line)
                .line_clamp(1)
                .text_color(title_color)
                .child(node.title.clone()),
        );
        // A stable element id gives this card's context menu its own state. The menu is
        // attached to the card that owns the press handler, before HoverCard wraps it;
        // building or selecting an item never touches selection or drag state.
        let card_element = element.id(format!("card-menu:{}", card.id));
        let menu_owner = cx.entity();
        let copy_target = card.id.clone();
        let card_id = card.id.clone();
        let claims_path = node
            .claims
            .first()
            .map(|claim| view.root.join(&claim.path));
        let rationale_path = node
            .rationale
            .as_deref()
            .map(|pointer| model.root.join(".deccy").join(pointer));
        let no_claims = claims_path.is_none();
        let no_rationale = rationale_path.is_none();
        let card_element = card_element.context_menu(move |menu, _window, _cx| {
            let (working_tree, show_ask, ask_count, can_expand, is_expanded) =
                menu_owner.read_with(_cx, |view: &AppView, _| {
                    (
                        view.shows_working_tree(),
                        view.shows_working_tree() && view.diff.is_none(),
                        view.agent_ask_count(&card_id),
                        view.diff.is_none()
                            && view.model.as_ref().is_some_and(|model| {
                                crate::expansion::is_expandable(model, &card_id)
                            }),
                        view.expansion.is_expanded(&card_id),
                    )
                });
            let menu = if show_ask {
                let owner = menu_owner.clone();
                let ask_card = card_id.clone();
                menu.item(
                    PopupMenuItem::new(format!("ask agent ({ask_count})…")).on_click(
                        move |_, window, cx| {
                            let card_id = ask_card.clone();
                            owner.update(cx, |view, cx| {
                                if !view.is_selected(&card_id) {
                                    view.select(card_id.clone(), cx);
                                }
                                view.open_agent_composer(window, cx);
                            });
                        },
                    ),
                )
            } else {
                menu
            };
            let owner = menu_owner.clone();
            let copy_target = copy_target.clone();
            let menu = menu.item(
                PopupMenuItem::new("copy id").on_click(move |_, _, cx| {
                    owner.update(cx, |view, cx| view.copy_id(&copy_target, cx));
                }),
            );
            let owner = menu_owner.clone();
            let claims_path = claims_path.clone();
            let menu = menu.item(
                PopupMenuItem::new("open claims in editor")
                    .disabled(no_claims)
                    .on_click(move |_, window, cx| {
                        if let Some(claim_path) = claims_path.clone() {
                            owner.update(cx, |view, cx| view.open_editor(claim_path, window, cx));
                        }
                    }),
            );
            let owner = menu_owner.clone();
            let rationale_path = rationale_path.clone();
            let menu = menu.item(
                PopupMenuItem::new("open rationale in editor")
                    .disabled(no_rationale)
                    .on_click(move |_, window, cx| {
                        if let Some(rationale_path) = rationale_path.clone() {
                            owner.update(cx, |view, cx| {
                                view.open_editor(rationale_path, window, cx)
                            });
                        }
                    }),
            );
            let menu = menu.item(PopupMenuItem::separator());
            let owner = menu_owner.clone();
            let menu = menu.item(
                PopupMenuItem::new("validate store")
                    .disabled(!working_tree)
                    .on_click(move |_, _, cx| {
                        owner.update(cx, |view, cx| {
                            view.start_actions(vec![crate::actions::Action::Validate], cx)
                        });
                    }),
            );
            let owner = menu_owner.clone();
            let card_id = card_id.clone();
            let expand_id = card_id.clone();
            let collapse_id = card_id.clone();
            let menu = menu.item(
                PopupMenuItem::new("centre on card").on_click(move |_, window, cx| {
                    owner.update(cx, |view, cx| view.centre_on(&card_id, window, cx));
                }),
            );
            let owner = menu_owner.clone();
            let menu = menu.item(
                PopupMenuItem::new("expand")
                    .disabled(!can_expand || is_expanded)
                    .on_click(move |_, _, cx| {
                        owner.update(cx, |view, cx| view.toggle_expansion(&expand_id, cx));
                    }),
            );
            let owner = menu_owner.clone();
            menu.item(
                PopupMenuItem::new("collapse")
                    .disabled(!can_expand || !is_expanded)
                    .on_click(move |_, _, cx| {
                        owner.update(cx, |view, cx| view.toggle_expansion(&collapse_id, cx));
                    }),
            )
        });
        if view.drag.is_some() || view.card_drag.is_some() || view.marquee.is_some() {
            surface = surface.child(
                card_element
                    .absolute()
                    .left(hover_left)
                    .top(hover_top)
                    .w(hover_width)
                    .h(hover_height),
            );
        } else {
            // HoverCard's own style goes to the popover; `trigger_style` positions the
            // container the parent lays out, which is where the card geometry belongs.
            // BottomCenter anchors the popover to the trigger's bottom edge, so a card near
            // the pane bottom gets its hover card above it rather than off-screen.
            let hover = HoverCard::new(format!("card-hover:{}", card.id))
                .anchor(Anchor::BottomCenter)
                .trigger_style(
                    StyleRefinement::default()
                        .absolute()
                        .left(hover_left)
                        .top(hover_top)
                        .w(hover_width)
                        .h(hover_height),
                )
                .trigger(card_element)
                .content(move |_, _, _| {
                    let node = &hover_node;
                    let kind_label = format!("{} · {}", node.kind, node.kind_type);
                    let mut body = div()
                        .w(px(320.))
                        .flex()
                        .flex_col()
                        .gap_1()
                        .p_2()
                        .rounded(px(6.))
                        .bg(*theme::PANEL)
                        .text_size(px(theme::TEXT_SMALL))
                        .child(
                            div()
                                .text_size(px(theme::TEXT_LARGE))
                                .text_color(*theme::TEXT)
                                .child(node.title.clone()),
                        )
                        .child(
                            div()
                                .text_color(*theme::MUTED)
                                .child(kind_label),
                        );
                    if !node.diff_summary.is_empty() {
                        body = body.child(
                            div()
                                .text_color(*theme::MUTED)
                                .child(node.diff_summary.clone()),
                        );
                    }
                    if !node.findings.is_empty() {
                        for line in &node.findings {
                            body = body.child(
                                div()
                                    .text_color(*theme::WARN)
                                    .child(line.clone()),
                            );
                        }
                        if !node.more_findings.is_empty() {
                            body = body.child(
                                div()
                                    .text_color(*theme::MUTED)
                                    .child(node.more_findings.clone()),
                            );
                        }
                    }
                    if !node.badges.is_empty() {
                        for (label, color) in &node.badges {
                            body = body.child(
                                div()
                                    .text_color(*color)
                                    .child(label.clone()),
                            );
                        }
                    }
                    body
                });
            surface = surface.child(hover);
        }
        if let Some(count) = history_stacks.get(&card.id) {
            let stack_node = card.id.clone();
            surface = surface.child(
                div()
                    .id(format!("history-stack-count:{}", card.id))
                    .test_support()
                    .absolute()
                    .left(px(rect.x + rect.w - theme::scale(26., zoom)))
                    .top(px(rect.y + theme::scale(4., zoom)))
                    .cursor(gpui::CursorStyle::PointingHand)
                    .on_click(cx.listener(move |view, _, _, cx| {
                        view.open_history_versions(&stack_node, cx);
                    }))
                    .child(
                        Label::new(format!("×{count}"))
                            .text_size(small)
                            .text_color(*theme::WARN),
                    ),
            );
        }
    }

    // Slim diff legend, only while an answered overlay is displayed.
    let diff_overlay_answered = view
        .lens_diff()
        .is_some_and(|diff| diff.overlay && diff.result.is_some());
    if diff_overlay_answered {
        if let Some(result) = view.lens_diff().and_then(|diff| diff.result.as_ref()) {
            let mut legend = div()
                .absolute()
                .top(px(8.))
                .left(px(8.))
                .flex()
                .items_center()
                .gap(px(10.))
                .p(px(4.))
                .rounded(px(4.))
                .bg(*theme::PANEL);
            let mut any = false;
            for (count, label, color) in [
                (result.graph.added.len(), "added", *theme::OK),
                (result.graph.changed.len(), "changed", *theme::WARN),
                (result.graph.removed.len(), "removed", *theme::DANGER),
            ] {
                if count == 0 {
                    continue;
                }
                any = true;
                let prefix = match label {
                    "added" => "+",
                    "changed" => "~",
                    _ => "\u{2212}",
                };
                legend = legend.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(4.))
                        .child(
                            div()
                                .w(px(10.))
                                .h(px(10.))
                                .rounded(px(2.))
                                .border_2()
                                .border_color(color),
                        )
                        .child(
                            div()
                                .text_size(px(theme::TEXT_SMALL))
                                .text_color(color)
                                .child(format!("{prefix}{count} {label}")),
                        ),
                );
            }
            if any {
                surface = surface.child(legend);
            }
        }
    }

    if let Some(marquee) = view.marquee.as_ref() {
        let rect = marquee_rect(marquee.start, marquee.current);
        surface = surface.child(
            div()
                .absolute()
                .left(px(rect.x))
                .top(px(rect.y))
                .w(px(rect.w))
                .h(px(rect.h))
                .border_1()
                .border_color(*theme::ACCENT)
                .bg(*theme::SELECTION),
        );
    }

    let pane_entity = cx.entity();
    surface
        .on_prepaint({
            let entity = pane_entity.clone();
            move |bounds, _window, cx| {
                let _ = entity.update(cx, |view, _cx| {
                    if view.graph_pane_bounds != Some(bounds) {
                        view.graph_pane_bounds = Some(bounds);
                    }
                });
            }
        })
        .id("graph-pane")
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|view: &mut AppView, event: &MouseDownEvent, _, cx| {
                // A fresh primary press starts a pan (or a platform marquee), never a
                // continuation of a card drag whose release happened outside the pane.
                view.card_drag = None;
                view.filters_open = false;
                view.terminal_focused = false;
                view.marquee = None;
                if event.modifiers.platform && view.diff.is_none() {
                    let local = view.pane_local_point(event.position);
                    view.drag = None;
                    view.marquee = Some(Marquee {
                        start: local,
                        current: local,
                        click_target: None,
                    });
                } else {
                    view.drag = Some((event.position, view.viewport.pan));
                }
                cx.stop_propagation();
                cx.notify();
            }),
        )
        .on_mouse_move(cx.listener(
            |view: &mut AppView, event: &MouseMoveEvent, _, cx| {
                if view.card_drag.is_some() && event.pressed_button != Some(MouseButton::Left) {
                    // A release outside the pane never reached mouse-up: drop the card drag too.
                    view.card_drag = None;
                    cx.notify();
                }
                if let Some(mut drag) = view.card_drag.clone() {
                    let now = (fx(event.position.x), fy(event.position.y));
                    if !drag.moved && !is_click(drag.start_screen, now) {
                        drag.moved = true;
                    }
                    view.card_drag = Some(drag.clone());
                    if drag.moved {
                        let centre = drag_centre(
                            drag.start_centre,
                            drag.start_screen,
                            now,
                            view.viewport.zoom,
                        );
                        view.positions.insert(drag.id.clone(), centre);
                        view.rebuild_layout();
                        cx.notify();
                    }
                }
                if view.marquee.is_some() {
                    if event.pressed_button != Some(MouseButton::Left) {
                        view.marquee = None;
                        cx.notify();
                        return;
                    }
                    let now = view.pane_local_point(event.position);
                    if let Some(marquee) = view.marquee.as_mut() {
                        marquee.current = now;
                    }
                    cx.notify();
                    return;
                }
                if view.drag.is_some() && event.pressed_button != Some(MouseButton::Left) {
                    // The left button was released off-pane, so our mouse-up handler never
                    // ran; drop the stale drag instead of panning on a button-less move.
                    view.drag = None;
                    cx.notify();
                    return;
                }
                if let Some((start, pan)) = view.drag {
                    view.viewport.pan = (
                        pan.0 + fx(event.position.x - start.x),
                        pan.1 + fy(event.position.y - start.y),
                    );
                    cx.notify();
                }
            },
        ))
        .on_mouse_up(
            MouseButton::Left,
            cx.listener(|view: &mut AppView, event: &MouseUpEvent, _, cx| {
                if let Some(marquee) = view.marquee.take() {
                    view.finish_marquee(marquee, event.position, cx);
                }
                if view.card_drag.is_some() {
                    view.card_drag = None;
                }
                if let Some((start, _)) = view.drag {
                    let start = (fx(start.x), fy(start.y));
                    let end = (fx(event.position.x), fy(event.position.y));
                    if is_click(start, end) {
                        view.clear_selection(cx);
                        view.search.active = false;
                    }
                }
                view.drag = None;
                cx.notify();
            }),
        )
        .on_scroll(cx.listener(AppView::on_scroll))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Badness, Counts, End, VisEdge, VisNode};

    const EPS: f32 = 1e-4;

    fn close(actual: f32, expected: f32, tol: f32, what: &str) {
        assert!(
            (actual - expected).abs() <= tol,
            "{what}: expected {expected}, got {actual} (tol {tol})"
        );
    }

    fn close_point(actual: (f32, f32), expected: (f32, f32), tol: f32, what: &str) {
        close(actual.0, expected.0, tol, &format!("{what}.x"));
        close(actual.1, expected.1, tol, &format!("{what}.y"));
    }

    fn sub(a: (f32, f32), b: (f32, f32)) -> (f32, f32) {
        (a.0 - b.0, a.1 - b.1)
    }

    fn dot(a: (f32, f32), b: (f32, f32)) -> f32 {
        a.0 * b.0 + a.1 * b.1
    }

    fn length(a: (f32, f32)) -> f32 {
        dot(a, a).sqrt()
    }

    fn id(letter: char) -> String {
        letter.to_string().repeat(32)
    }

    fn card(id: &str, rect: Rect) -> Card {
        Card {
            id: id.to_string(),
            rect,
            rank: 0,
            ghost: false,
        }
    }

    fn node(id: &str) -> VisNode {
        VisNode {
            id: id.to_string(),
            short: id[..8].to_string(),
            kind: deccy::record::Kind::Decision,
            kind_type: "text".to_string(),
            title: "Decision".to_string(),
            digest: "0".repeat(64),
            rationale: None,
            claims: Vec::new(),
            head: Vec::new(),
            tail: Vec::new(),
            bad: Badness::default(),
            findings: Vec::new(),
        }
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

    fn synthetic_model(ids: &[&str], edges: &[(&str, &str)]) -> Model {
        Model {
            root: std::path::PathBuf::from("/unused"),
            vcs: deccy::vcs::Backend::None,
            nodes: ids.iter().map(|id| (id.to_string(), node(id))).collect(),
            order: ids.iter().map(|id| id.to_string()).collect(),
            edges: edges.iter().map(|(from, to)| edge(from, to)).collect(),
            ghosts: std::collections::BTreeMap::new(),
            findings: Vec::new(),
            counts: Counts::default(),
            conflicts: crate::conflicts::ConflictState::NoVcs,
        }
    }

    fn set(ids: &[&str]) -> BTreeSet<String> {
        ids.iter().map(|id| id.to_string()).collect()
    }

    /// A `ZoomToFit` for `centre` with no fixed zoom limits. The struct-update base is
    /// a real layout so this keeps compiling while the limit fields are removed.
    fn zoom_to_fit(centre: (f32, f32)) -> ZoomToFit {
        let base = crate::layout::layout(&synthetic_model(&[], &[])).zoom_to_fit;
        ZoomToFit { centre, ..base }
    }

    /// The raw fit ratio, with the same epsilon guard the viewport uses for a zero dimension.
    fn raw_fit(bounds: &Rect, pane: (f32, f32)) -> f32 {
        let width = bounds.w.max(f32::EPSILON);
        let height = bounds.h.max(f32::EPSILON);
        (pane.0 / width).min(pane.1 / height)
    }

    /// Frozen relative zoom-out slack: the floor sits 20% further out than fit.
    const CONTRACT_ZOOM_OUT_SLACK: f32 = 0.8;

    /// Oracle for the frozen contract, used by the on_scroll behaviour tests. The
    /// production helper is pinned to exactly this relationship by
    /// `zoom_out_floor_is_the_looser_fit_ratio_across_panes`.
    fn contract_zoom_out_floor(bounds: &Rect, pane: (f32, f32)) -> f32 {
        Viewport::fit_zoom(bounds, pane) * CONTRACT_ZOOM_OUT_SLACK
    }

    /// Red-phase probe: until the production `Viewport::zoom_out_floor` exists, calls
    /// resolve here and fail loudly at runtime instead of breaking the whole test
    /// binary at compile time. Once the inherent method exists it wins method
    /// resolution and the same test exercises production code.
    #[allow(dead_code)]
    trait ZoomOutFloorProbe {
        fn zoom_out_floor(bounds: &Rect, pane: (f32, f32)) -> f32;
    }

    #[allow(dead_code)]
    impl ZoomOutFloorProbe for Viewport {
        fn zoom_out_floor(_bounds: &Rect, _pane: (f32, f32)) -> f32 {
            panic!("Viewport::zoom_out_floor is missing from production code")
        }
    }

    #[test]
    fn viewport_contract_has_no_fixed_zoom_limits() {
        let source = include_str!("graph_pane.rs");
        let production = source
            .split("\n#[cfg(test)]\nmod tests {")
            .next()
            .expect("graph pane production source");
        for forbidden in [
            "pub const MIN_ZOOM",
            "pub const MAX_ZOOM",
            "Viewport::MIN_ZOOM",
            "Viewport::MAX_ZOOM",
            "fit.min_zoom",
            "fit.max_zoom",
        ] {
            assert!(
                !production.contains(forbidden),
                "the viewport contract must not keep a fixed zoom limit {forbidden:?}"
            );
        }
    }

    /// The viewport exposes the raw fit ratio as its own helper, so `fit` and the
    /// zoom-out floor can never disagree about what "fit" means.
    #[test]
    fn viewport_exposes_fit_zoom_and_reuses_it_in_fit() {
        let production = stage_b_production();
        let compact = stage_b_compact(&production);
        assert!(
            compact.contains("pubfnfit_zoom(bounds:&Rect,pane:(f32,f32))->f32"),
            "Viewport must expose `fit_zoom(bounds: &Rect, pane: (f32, f32)) -> f32`: {production:?}"
        );
        let fit = stage4_brace_block(&production, "pub fn fit(");
        assert!(
            fit.contains("fit_zoom("),
            "Viewport::fit must reuse fit_zoom so fit and the zoom-out floor agree: {fit:?}"
        );
        let zoom_at = stage4_brace_block(&production, "pub fn zoom_at(");
        assert!(
            stage_b_compact(zoom_at).contains("min_zoom:f32"),
            "Viewport::zoom_at must take a dynamic `min_zoom: f32` floor: {zoom_at:?}"
        );
    }

    /// `Viewport::zoom_out_floor` exposes the looser relative floor and derives it
    /// from `fit_zoom` so it stays dynamic (no fixed absolute zoom limit).
    #[test]
    fn viewport_exposes_zoom_out_floor_from_fit_zoom() {
        let production = stage_b_production();
        let compact = stage_b_compact(&production);
        assert!(
            compact.contains("pubfnzoom_out_floor(bounds:&Rect,pane:(f32,f32))->f32"),
            "Viewport must expose `zoom_out_floor(bounds: &Rect, pane: (f32, f32)) -> f32`: {production:?}"
        );
        let body = stage4_brace_block(&production, "pub fn zoom_out_floor(");
        assert!(
            body.contains("fit_zoom("),
            "zoom_out_floor must derive from fit_zoom so it tracks layout and pane size: {body:?}"
        );
    }

    #[test]
    fn new_is_identity_and_screen_world_roundtrip() {
        let identity = Viewport::new();
        close(identity.zoom, 1., EPS, "new zoom");
        close_point(identity.pan, (0., 0.), EPS, "new pan");
        let point = (37.5, -12.25);
        close_point(identity.screen(point), point, EPS, "identity screen");
        close_point(identity.world(point), point, EPS, "identity world");

        let views = [
            Viewport { pan: (0., 0.), zoom: 1. },
            Viewport { pan: (120.5, -43.25), zoom: 0.7 },
            Viewport { pan: (-80., 15.), zoom: 2.5 },
            Viewport { pan: (3., 4.), zoom: 0.35 },
        ];
        let points = [(0., 0.), (123.4, 567.8), (-90.125, 40.75), (1000., -1000.)];
        for (vi, view) in views.iter().enumerate() {
            for (pi, world) in points.iter().copied().enumerate() {
                let screen = view.screen(world);
                close_point(
                    view.world(screen),
                    world,
                    1e-4,
                    &format!("roundtrip view {vi}, point {pi}"),
                );
            }
        }
    }

    #[test]
    fn pan_by_translates_screen_space() {
        let mut view = Viewport { pan: (5., 7.), zoom: 1.3 };
        let world = (42., -18.);
        let before = view.screen(world);
        view.pan_by(10., -5.);
        let after = view.screen(world);
        close_point(
            after,
            (before.0 + 10., before.1 - 5.),
            EPS,
            "screen delta must equal the pan delta",
        );
        close_point(view.pan, (15., 2.), EPS, "pan field");
        close(view.zoom, 1.3, EPS, "pan must not change zoom");
        close_point(view.world(after), world, EPS, "world point is unchanged");
    }

    #[test]
    fn zoom_at_keeps_cursor_world_point_fixed() {
        let cursor = (300., 200.);
        let mut view = Viewport::new();
        for factor in [1.2f32, 0.8, 2.0] {
            let before_world = view.world(cursor);
            let before_zoom = view.zoom;
            view.zoom_at(cursor, factor, 0.0);
            close(
                view.zoom,
                before_zoom * factor,
                1e-4,
                &format!("zoom after factor {factor}"),
            );
            close_point(
                view.world(cursor),
                before_world,
                1e-3,
                &format!("world under cursor after factor {factor}"),
            );
        }
    }

    #[test]
    fn manual_zoom_crosses_the_old_limits_without_clamping_and_keeps_the_anchor() {
        let cursor = (420., 260.);
        let mut view = Viewport::new();
        let anchor = view.world(cursor);
        for step in 0..10 {
            view.zoom_at(cursor, 1.2, 0.0);
            assert!(
                view.zoom.is_finite() && view.zoom > 0.0,
                "zoom must stay finite and positive at step {step}: {view:?}"
            );
            close_point(
                view.world(cursor),
                anchor,
                1e-2,
                &format!("anchor after zoom-in {step}"),
            );
        }
        assert!(
            view.zoom > 2.5,
            "manual zoom-in must pass the old 2.5 ceiling, got {}",
            view.zoom
        );

        for step in 0..7 {
            view.zoom_at(cursor, 0.5, 0.0);
            assert!(
                view.zoom.is_finite() && view.zoom > 0.0,
                "zoom must stay finite and positive at zoom-out step {step}: {view:?}"
            );
            close_point(
                view.world(cursor),
                anchor,
                1e-1,
                &format!("anchor after zoom-out {step}"),
            );
        }
        assert!(
            view.zoom < 0.05,
            "manual zoom-out must pass the old 0.05 floor, got {}",
            view.zoom
        );

        // Keep zooming out far past any fixed floor: the state stays finite and positive.
        for _ in 0..20 {
            view.zoom_at(cursor, 0.5, 0.0);
        }
        assert!(
            view.zoom.is_finite() && view.zoom > 0.0,
            "repeated zoom-out must stay finite and positive: {view:?}"
        );
    }

    #[test]
    fn zoom_at_ignores_invalid_and_unrepresentable_steps() {
        for factor in [0.0f32, -1.0, f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let mut view = Viewport { pan: (120., -30.), zoom: 0.7 };
            let before = view;
            view.zoom_at((250., 180.), factor, 0.0);
            assert_eq!(view, before, "factor {factor} must leave the viewport untouched");
        }

        // `old * factor` is finite (f32::MAX) but the pan arithmetic overflows.
        let mut view = Viewport { pan: (10., 20.), zoom: 1.0 };
        let before = view;
        view.zoom_at((250., 180.), f32::MAX, 0.0);
        assert_eq!(view, before, "a step that poisons pan must be ignored");

        // A valid factor that underflows the zoom to zero must be ignored too.
        let mut view = Viewport { pan: (10., 20.), zoom: f32::MIN_POSITIVE };
        let before = view;
        view.zoom_at((250., 180.), 1e-8, 0.0);
        assert_eq!(view, before, "a step that underflows zoom to zero must be ignored");
    }

    #[test]
    fn fit_uses_the_raw_pane_ratio_without_a_floor_or_ceiling() {
        fn check(bounds: Rect, pane: (f32, f32), label: &str) {
            let fit = zoom_to_fit(bounds.centre());
            let view = Viewport::fit(&bounds, pane, &fit);
            let expected = raw_fit(&bounds, pane);
            assert!(
                expected.is_finite() && expected > 0.0,
                "{label}: fixture must have a finite positive raw fit: {expected}"
            );
            close(
                view.zoom,
                expected,
                expected.abs() * 1e-4 + 1e-6,
                &format!("{label}: raw zoom"),
            );
            close_point(
                view.screen(fit.centre),
                (pane.0 * 0.5, pane.1 * 0.5),
                1e-3,
                &format!("{label}: centre in pane"),
            );

            let scaled_w = bounds.w * view.zoom;
            let scaled_h = bounds.h * view.zoom;
            let dim_tol = 1e-3 * pane.0.max(pane.1).max(1.0);
            assert!(
                (scaled_w - pane.0).abs() <= dim_tol || (scaled_h - pane.1).abs() <= dim_tol,
                "{label}: the limiting pane dimension must be hit exactly: \
                 scaled {scaled_w}x{scaled_h} for pane {pane:?}"
            );

            let corner_tol = 1e-3 * pane.0.max(pane.1).max(1.0);
            for corner in [
                (bounds.x, bounds.y),
                (bounds.right(), bounds.y),
                (bounds.x, bounds.bottom()),
                (bounds.right(), bounds.bottom()),
            ] {
                let screen = view.screen(corner);
                assert!(
                    screen.0 >= -corner_tol
                        && screen.0 <= pane.0 + corner_tol
                        && screen.1 >= -corner_tol
                        && screen.1 <= pane.1 + corner_tol,
                    "{label}: corner {corner:?} must land inside {pane:?}, got {screen:?} at zoom {}",
                    view.zoom
                );
            }
        }

        check(
            Rect { x: 100., y: 80., w: 1000., h: 600. },
            (800., 500.),
            "width-limited",
        );
        check(
            Rect { x: -30., y: 7., w: 600., h: 1000. },
            (800., 500.),
            "height-limited",
        );
        check(
            Rect { x: 0., y: 0., w: 1000., h: 600. },
            (1., 1.),
            "tiny pane",
        );
        check(
            Rect { x: -4., y: -9., w: 10., h: 10. },
            (10000., 10000.),
            "huge pane far above the old ceiling",
        );
        check(
            Rect { x: -5000., y: -5000., w: 20000., h: 20000. },
            (800., 500.),
            "huge bounds far below the old floor",
        );
        check(
            Rect { x: 1., y: 2., w: 3., h: 700. },
            (900., 100.),
            "odd aspect ratio",
        );
        check(
            Rect { x: 10., y: 20., w: 4., h: 2. },
            (800., 500.),
            "tiny bounds far above the old ceiling",
        );
    }

    #[test]
    fn fit_degenerate_panes_and_bounds_stay_finite_and_positive() {
        for bounds in [
            Rect { x: 0., y: 0., w: 0., h: 0. },
            Rect { x: 3., y: -2., w: 1., h: 0. },
            Rect { x: 5., y: -2., w: 0., h: 100. },
        ] {
            for pane in [(0., 0.), (0., 500.), (800., 0.), (1., 1.), (800., 500.)] {
                let fit = zoom_to_fit(bounds.centre());
                let view = Viewport::fit(&bounds, pane, &fit);
                assert!(
                    view.zoom.is_finite() && view.zoom > 0.0,
                    "degenerate fit must stay finite and positive: bounds {bounds:?} pane {pane:?} -> {view:?}"
                );
                assert!(
                    view.pan.0.is_finite() && view.pan.1.is_finite(),
                    "degenerate fit pan must stay finite: bounds {bounds:?} pane {pane:?} -> {view:?}"
                );
            }
        }
    }

    #[test]
    fn fit_keeps_a_wide_grouped_graph_fully_inside_a_small_pane() {
        let mut model = synthetic_model(&[], &[]);
        let ids: Vec<String> = (0..40).map(|index| format!("{index:032}")).collect();
        for (index, id) in ids.iter().enumerate() {
            let mut node = node(id);
            node.kind_type = format!("type-{index:02}");
            model.nodes.insert(id.clone(), node);
        }
        let layout = crate::layout::layout_by_type(&model, false);
        let pane = (320.0, 200.0);
        let view = Viewport::fit(&layout.bounds, pane, &layout.zoom_to_fit);
        let expected = raw_fit(&layout.bounds, pane);
        close(
            view.zoom,
            expected,
            expected.abs() * 1e-4 + 1e-6,
            "a wide grouped graph must fit at the raw ratio",
        );
        assert!(
            view.zoom < 0.05,
            "fixture must need a zoom below the old floor: zoom={} bounds={:?}",
            view.zoom,
            layout.bounds
        );
        let bounds = layout.bounds;
        for corner in [
            (bounds.x, bounds.y),
            (bounds.x + bounds.w, bounds.y),
            (bounds.x, bounds.y + bounds.h),
            (bounds.x + bounds.w, bounds.y + bounds.h),
        ] {
            let screen = view.screen(corner);
            assert!(
                screen.0 >= -EPS && screen.0 <= pane.0 + EPS && screen.1 >= -EPS && screen.1 <= pane.1 + EPS,
                "corner {corner:?} must land inside {pane:?}, got {screen:?} at zoom {}",
                view.zoom
            );
        }
    }

    /// `fit_zoom` is exactly the raw pane ratio for flow, lane-grouped and
    /// cluster-grouped layouts; `fit` uses the same value; a larger pane raises
    /// the floor and a smaller one lowers it; degenerate inputs fall back to a
    /// finite positive zoom.
    #[test]
    fn fit_zoom_is_the_raw_ratio_for_every_layout_and_tracks_the_pane_size() {
        let mut model = synthetic_model(&[], &[]);
        let ids: Vec<String> = (0..24).map(|index| format!("{index:032}")).collect();
        for (index, id) in ids.iter().enumerate() {
            let mut node = node(id);
            node.kind_type = format!("type-{:02}", index % 6);
            model.nodes.insert(id.clone(), node);
        }
        let layouts = [
            ("flow", crate::layout::layout(&model)),
            ("lanes", crate::layout::layout_by_type(&model, false)),
            ("clusters", crate::layout::layout_by_type_clusters(&model, false)),
        ];
        for (name, layout) in layouts {
            for pane in [(320., 200.), (800., 500.), (64., 64.)] {
                let expected = raw_fit(&layout.bounds, pane);
                let actual = Viewport::fit_zoom(&layout.bounds, pane);
                close(
                    actual,
                    expected,
                    expected.abs() * 1e-4 + 1e-6,
                    &format!("{name} fit_zoom for pane {pane:?}"),
                );
                let fit = Viewport::fit(&layout.bounds, pane, &layout.zoom_to_fit);
                close(
                    fit.zoom,
                    actual,
                    1e-6,
                    &format!("{name} fit must agree with fit_zoom for pane {pane:?}"),
                );
            }
            let small = Viewport::fit_zoom(&layout.bounds, (320., 200.));
            let large = Viewport::fit_zoom(&layout.bounds, (800., 500.));
            assert!(
                large > small,
                "{name}: a larger pane must raise the fit floor ({large} > {small})"
            );
        }

        for bounds in [
            Rect { x: 0., y: 0., w: 0., h: 0. },
            Rect { x: 3., y: -2., w: 0., h: 100. },
        ] {
            for pane in [(0., 0.), (800., 500.)] {
                let zoom = Viewport::fit_zoom(&bounds, pane);
                assert!(
                    zoom.is_finite() && zoom > 0.0,
                    "degenerate fit_zoom must stay finite and positive: bounds {bounds:?} pane {pane:?} -> {zoom}"
                );
            }
        }
    }

    /// Judge (review): `fit_zoom` stays finite and positive for extreme/degenerate
    /// panes and bounds, and `fit` always reports exactly that same zoom.
    #[test]
    fn fit_zoom_extremes_match_fit_and_stay_finite() {
        let bounds_cases = [
            Rect { x: 0., y: 0., w: 0., h: 0. },
            Rect { x: -1e30, y: 1e30, w: f32::MIN_POSITIVE, h: f32::MIN_POSITIVE },
            Rect { x: 0., y: 0., w: f32::MAX, h: f32::MAX },
            Rect { x: f32::MAX, y: f32::MAX, w: 1., h: 1. },
            Rect { x: 0., y: 0., w: 1., h: 1e-38 },
            Rect { x: f32::NAN, y: 0., w: f32::NAN, h: 10. },
        ];
        let panes = [
            (0., 0.),
            (-5., 20.),
            (f32::NAN, 100.),
            (f32::INFINITY, 50.),
            (f32::MIN_POSITIVE, f32::MIN_POSITIVE),
            (f32::MAX, f32::MAX),
            (1e-30, 1e30),
            (1e30, 1e-30),
            (64., 64.),
        ];
        for bounds in bounds_cases {
            for pane in panes {
                let zoom = Viewport::fit_zoom(&bounds, pane);
                assert!(
                    zoom.is_finite() && zoom > 0.0,
                    "fit_zoom must stay finite and positive: bounds {bounds:?} pane {pane:?} -> {zoom}"
                );
                let fit = Viewport::fit(&bounds, pane, &zoom_to_fit((0., 0.)));
                assert_eq!(
                    fit.zoom, zoom,
                    "fit must report exactly fit_zoom: bounds {bounds:?} pane {pane:?}"
                );
            }
        }
    }

    /// The looser zoom-out floor is exactly 0.8 * the current fit ratio for
    /// wide/tall/tiny/huge panes in every layout mode, so it stays dynamic and
    /// always sits further out than fit (never a fixed absolute limit).
    #[test]
    fn zoom_out_floor_is_the_looser_fit_ratio_across_panes() {
        let mut model = synthetic_model(&[], &[]);
        let ids: Vec<String> = (0..18).map(|index| format!("{index:032}")).collect();
        for (index, id) in ids.iter().enumerate() {
            let mut node = node(id);
            node.kind_type = format!("type-{:02}", index % 4);
            model.nodes.insert(id.clone(), node);
        }
        let layouts = [
            ("flow", crate::layout::layout(&model)),
            ("lanes", crate::layout::layout_by_type(&model, false)),
            ("clusters", crate::layout::layout_by_type_clusters(&model, false)),
        ];
        let panes = [
            ("wide", (1600., 320.)),
            ("tall", (240., 1400.)),
            ("tiny", (1., 1.)),
            ("huge", (1e6, 1e6)),
            ("degenerate", (0., 0.)),
        ];
        for (name, layout) in layouts {
            for (pane_name, pane) in panes {
                let fit = Viewport::fit_zoom(&layout.bounds, pane);
                let floor = Viewport::zoom_out_floor(&layout.bounds, pane);
                assert!(
                    floor.is_finite() && floor > 0.0,
                    "{name}/{pane_name}: the zoom-out floor must stay finite and positive: {floor}"
                );
                close(
                    floor,
                    fit * CONTRACT_ZOOM_OUT_SLACK,
                    fit.abs() * 1e-5 + 1e-6,
                    &format!("{name}/{pane_name} zoom-out floor"),
                );
                assert!(
                    floor < fit,
                    "{name}/{pane_name}: the floor must be looser than fit: {floor} < {fit}"
                );
            }
        }
        // Pane size still drives the floor: a larger pane raises it, exactly like fit.
        let bounds = crate::layout::layout(&model).bounds;
        assert!(
            Viewport::zoom_out_floor(&bounds, (800., 500.))
                > Viewport::zoom_out_floor(&bounds, (320., 200.)),
            "the floor must track the pane size instead of a fixed limit"
        );
    }

    #[test]
    fn hit_test_topmost_half_open_boundary() {
        let first = Rect { x: 10., y: 10., w: 80., h: 40. }; // [10,90) x [10,50)
        let other = Rect { x: 200., y: 200., w: 100., h: 40. };
        let overlap = first; // deliberate exact overlap pair
        let top = Rect { x: 30., y: 20., w: 40., h: 20. }; // [30,70) x [20,40)
        let cards = [
            card("a", first),
            card("b", other),
            card("c", overlap),
            card("d", top),
        ];

        assert_eq!(hit_test(&cards, (50., 30.)), Some(3), "later card wins");
        assert_eq!(hit_test(&cards[..3], (50., 30.)), Some(2), "overlap pair");
        assert_eq!(hit_test(&cards, (69.999, 39.999)), Some(3), "just inside");
        assert_eq!(hit_test(&cards, (30., 20.)), Some(3), "left/top edges are inside");
        assert_eq!(hit_test(&cards, (70., 30.)), Some(2), "right edge is outside");
        assert_eq!(hit_test(&cards, (50., 40.)), Some(2), "bottom edge is outside");
        assert_eq!(hit_test(&cards, (10., 10.)), Some(2), "left/top of overlap pair");
        assert_eq!(hit_test(&cards, (90., 30.)), None, "exact right edge of last card");
        assert_eq!(hit_test(&cards, (50., 50.)), None, "exact bottom edge of last card");
        assert_eq!(hit_test(&cards, (150., 150.)), None, "gap between cards");
        assert_eq!(hit_test(&cards[1..2], (250., 220.)), Some(0), "index into slice");
        assert_eq!(hit_test(&[], (0., 0.)), None, "empty slice");
    }

    #[test]
    fn neighbours_are_direct_both_directions_and_include_self() {
        let a = id('a');
        let x = id('x');
        let b = id('b');
        let z = id('z');
        let model = synthetic_model(
            &[&a, &x, &b, &z],
            &[(&a, &x), (&x, &b), (&x, &b), (&b, &x)],
        );

        assert_eq!(neighbours(&model, &x), set(&[&a, &x, &b]), "both directions, deduped");
        assert_eq!(neighbours(&model, &a), set(&[&a, &x]));
        assert_eq!(neighbours(&model, &b), set(&[&b, &x]));
        assert_eq!(neighbours(&model, &z), set(&[&z]), "unrelated node");
        assert_eq!(neighbours(&model, "missing"), set(&["missing"]), "self always included");
    }

    #[test]
    fn stage_b1_selected_neighbourhood_unions_every_selected_nodes_neighbourhood() {
        let a = id('a');
        let b = id('b');
        let c = id('c');
        let d = id('d');
        let model = synthetic_model(&[&a, &b, &c, &d], &[(&a, &b), (&c, &d)]);

        assert_eq!(
            selected_neighbourhood(&model, &[], false),
            None,
            "no selection keeps the no-selection highlight path"
        );
        assert_eq!(
            selected_neighbourhood(&model, &[a.clone()], false),
            Some(set(&[&a, &b])),
            "single selection is unchanged"
        );
        assert_eq!(
            selected_neighbourhood(&model, &[a.clone(), c.clone()], false),
            Some(set(&[&a, &b, &c, &d])),
            "edge highlights must union every selected node's neighbourhood"
        );
    }

    #[test]
    fn arrowhead_has_apex_at_end_and_scale() {
        let end = (10., 7.);
        let control = (4., -1.); // direction (6, 8) -> unit (0.6, 0.8)
        let size = 6.;
        let tri = arrowhead(end, control, size);
        assert_eq!(tri[0], end, "apex is end");

        let axis = (0.6f32, 0.8f32);
        let normal = (-axis.1, axis.0);
        for corner in [tri[1], tri[2]] {
            let from_apex = sub(corner, end);
            close(dot(from_apex, axis), -size, 1e-3, "base is size behind apex");
            close(dot(from_apex, normal).abs(), size * 0.5, 1e-3, "half width");
            assert!(corner.0.is_finite() && corner.1.is_finite(), "finite corner");
        }
        close(
            dot(sub(tri[1], end), normal) + dot(sub(tri[2], end), normal),
            0.,
            1e-3,
            "symmetric about the axis",
        );
        let midpoint = ((tri[1].0 + tri[2].0) * 0.5, (tri[1].1 + tri[2].1) * 0.5);
        close_point(
            midpoint,
            (end.0 - size * axis.0, end.1 - size * axis.1),
            1e-3,
            "base midpoint",
        );
        let base = length(sub(tri[1], tri[2]));
        close(base, size, 1e-3, "base length equals size");
        let doubled = arrowhead(end, control, size * 2.);
        assert_eq!(doubled[0], end, "scaling keeps the apex");
        close(length(sub(doubled[1], doubled[2])), base * 2., 1e-3, "doubling size");

        let degenerate = arrowhead((1., 2.), (1., 2.), 4.);
        assert_eq!(degenerate.len(), 3);
        assert_eq!(degenerate[0], (1., 2.), "degenerate apex");
        for corner in [degenerate[1], degenerate[2]] {
            assert!(corner.0.is_finite() && corner.1.is_finite(), "finite fallback corner");
            close(dot(sub(corner, (1., 2.)), (1., 0.)), -4., 1e-3, "+x fallback");
            close(dot(sub(corner, (1., 2.)), (0., 1.)).abs(), 2., 1e-3, "+x half width");
        }
    }

    #[test]
    fn empty_store_and_zero_size_pane_fit_to_finite_numbers() {
        let model = synthetic_model(&[], &[]);
        assert!(model.nodes.is_empty() && model.edges.is_empty(), "empty fixture");
        let layout = crate::layout::layout(&model);
        assert!(layout.cards.is_empty() && layout.edges.is_empty(), "empty layout");
        for value in [
            layout.bounds.x,
            layout.bounds.y,
            layout.bounds.w,
            layout.bounds.h,
            layout.zoom_to_fit.centre.0,
            layout.zoom_to_fit.centre.1,
        ] {
            assert!(value.is_finite(), "layout produced a non-finite number: {value}");
        }

        for pane in [(0., 0.), (800., 500.), (1., 1.)] {
            let view = Viewport::fit(&layout.bounds, pane, &layout.zoom_to_fit);
            assert!(view.pan.0.is_finite() && view.pan.1.is_finite(), "fit pan finite for {pane:?}");
            assert!(view.zoom.is_finite(), "fit zoom finite for {pane:?}");
            let screen = view.screen(layout.zoom_to_fit.centre);
            assert!(screen.0.is_finite() && screen.1.is_finite(), "fit screen finite for {pane:?}");
            let world = view.world(screen);
            assert!(world.0.is_finite() && world.1.is_finite(), "fit inverse finite for {pane:?}");
            assert!(view.zoom > 0., "fit must stay at a positive zoom for {pane:?}");
            if pane.0 > 0. && pane.1 > 0. {
                let expected = raw_fit(&layout.bounds, pane);
                close(
                    view.zoom,
                    expected,
                    expected.abs() * 1e-4 + 1e-6,
                    &format!("fit must use the raw ratio for {pane:?}"),
                );
            }
        }

        let one_card = crate::layout::layout(&synthetic_model(&[&id('a')], &[]));
        let view = Viewport::fit(&one_card.bounds, (0., 0.), &one_card.zoom_to_fit);
        assert!(
            view.pan.0.is_finite() && view.pan.1.is_finite() && view.zoom.is_finite(),
            "a zero-size pane must not produce a non-finite viewport: {view:?}"
        );
    }

    #[test]
    fn zoom_at_non_positive_factors_stay_finite() {
        for factor in [0.0f32, -1.0] {
            let mut view = Viewport { pan: (120., -30.), zoom: 0.05 };
            let before = view;
            view.zoom_at((250., 180.), factor, 0.0);
            assert_eq!(view, before, "factor {factor} must be ignored");
        }

        let mut view = Viewport { pan: (120., -30.), zoom: 0.05 };
        view.zoom_at((250., 180.), f32::MIN_POSITIVE, 0.0);
        assert!(
            view.zoom.is_finite() && view.zoom > 0.0 && view.pan.0.is_finite() && view.pan.1.is_finite(),
            "a tiny positive factor produced a non-finite viewport: {view:?}"
        );
        assert!(
            view.zoom < 0.05,
            "a valid tiny factor must not be floored at 0.05: {view:?}"
        );
    }

    #[test]
    fn zoom_at_nan_factor_must_not_poison_the_viewport() {
        let mut view = Viewport { pan: (120., -30.), zoom: 1.25 };
        view.zoom_at((250., 180.), f32::NAN, 0.0);
        assert!(
            view.zoom.is_finite() && view.pan.0.is_finite() && view.pan.1.is_finite(),
            "a NaN wheel factor must not produce a NaN viewport: {view:?}"
        );
    }

    /// Zoom-out respects the dynamic floor: it clamps to it from above, is a
    /// no-op at or below it (never zooms back in), while zoom-in stays unbounded.
    #[test]
    fn zoom_out_is_floored_at_min_zoom_without_zooming_back_in() {
        let cursor = (300., 200.);
        let floor = 0.25;

        let mut view = Viewport { pan: (12., -7.), zoom: 1.0 };
        let anchor = view.world(cursor);
        view.zoom_at(cursor, 0.5, floor);
        close(view.zoom, 0.5, 1e-6, "a zoom-out above the floor is not clamped");
        close_point(view.world(cursor), anchor, 1e-4, "unclamped zoom-out keeps the anchor");

        view.zoom_at(cursor, 0.01, floor);
        close(view.zoom, floor, 1e-6, "a zoom-out crossing the floor clamps to it");
        assert!(
            view.zoom.is_finite() && view.zoom > 0.0 && view.pan.0.is_finite() && view.pan.1.is_finite(),
            "clamped zoom-out stays finite and positive: {view:?}"
        );

        let at_floor = view;
        view.zoom_at(cursor, 0.5, floor);
        assert_eq!(view, at_floor, "zoom-out at the floor must be an exact no-op");

        let mut below = Viewport { pan: (3., 4.), zoom: 0.2 };
        let before = below;
        below.zoom_at(cursor, 0.5, floor);
        assert_eq!(below, before, "zoom-out below the floor must not zoom back in");

        let mut zoom_in = Viewport { pan: (-2., 9.), zoom: floor };
        let anchor = zoom_in.world(cursor);
        zoom_in.zoom_at(cursor, 10.0, floor);
        close(zoom_in.zoom, floor * 10.0, 1e-5, "zoom-in is unbounded above the floor");
        close_point(zoom_in.world(cursor), anchor, 1e-3, "zoom-in keeps the anchor");

        let mut unbounded = Viewport::new();
        unbounded.zoom_at(cursor, 0.1, 0.0);
        close(unbounded.zoom, 0.1, 1e-6, "a 0.0 floor keeps zoom-out unbounded");
    }

    /// Judge (Stage B): behavioural pin for the pure `zoom_anchor` contract, beyond
    /// the source-shape pin later in this module. Inside (half-open) returns the
    /// cursor; any outside side or a non-finite cursor centres; a degenerate or
    /// non-finite pane falls back to the origin.
    #[test]
    fn stage_b_judge_zoom_anchor_behaviour() {
        let pane = (800., 600.);
        for cursor in [(0., 0.), (400., 300.), (799.9, 599.9)] {
            assert_eq!(zoom_anchor(cursor, pane), cursor, "inside cursor {cursor:?}");
        }
        for cursor in [(-1., 5.), (5., -1.), (800., 5.), (5., 600.), (900., 700.)] {
            assert_eq!(zoom_anchor(cursor, pane), (400., 300.), "outside cursor {cursor:?} centres");
        }
        for cursor in [(f32::NAN, 5.), (5., f32::INFINITY), (f32::NEG_INFINITY, 5.)] {
            assert_eq!(zoom_anchor(cursor, pane), (400., 300.), "non-finite cursor {cursor:?} centres");
        }
        for bad_pane in [(0., 600.), (800., 0.), (-5., 600.), (f32::NAN, 600.), (800., f32::INFINITY)] {
            assert_eq!(zoom_anchor((5., 5.), bad_pane), (0., 0.), "degenerate pane {bad_pane:?} anchors at origin");
        }
    }

    /// Judge (Stage B): behavioural pin for `hover_finding_label`: known codes map
    /// to id-free phrases; the fallback strips standalone 32-char deccy ids
    /// (reverse-hex alphabet `k..z`, not hex), `<id>.json` filenames, 64-char hex
    /// digests, and short (8-char) hex id tokens (including punctuation-wrapped
    /// ones), keeps ordinary words and paths, and returns the code itself when
    /// nothing else remains.
    #[test]
    fn stage_b_judge_hover_finding_label_behaviour() {
        let id32 = "k".repeat(32);
        let other32 = "z".repeat(32);
        let digest64 = "a".repeat(64);
        assert_eq!(id32.len(), 32);
        assert_eq!(hover_finding_label("no-rationale", &format!("no-rationale {id32}")), "No rationale");
        assert_eq!(hover_finding_label("missing-rationale", "whatever"), "Missing rationale");
        let realistic_id = "kz97".repeat(8);
        assert_eq!(realistic_id.len(), 32);
        let realistic_line = format!(
            "missing_rationale: node {realistic_id} is missing rationale rationale/{realistic_id}.md some title text could not inspect /tmp/x/.deccy/rationale/{realistic_id}.md: No such file or directory"
        );
        let missing_rationale_label = hover_finding_label("missing_rationale", &realistic_line);
        assert_eq!(missing_rationale_label, "Missing rationale");
        assert!(
            !missing_rationale_label.contains(&realistic_id),
            "missing_rationale label leaks an id: {missing_rationale_label:?}"
        );
        assert_eq!(hover_finding_label("missing-claim", &format!("missing-claim {id32}")), "Missing claim");
        assert_eq!(hover_finding_label("stale", "whatever"), "Stale pin");
        assert_eq!(hover_finding_label("drift", "whatever"), "Drifted claim");
        assert_eq!(hover_finding_label("orphan", &format!("orphan {id32}")), "Orphan");
        assert_eq!(hover_finding_label("broken", &format!("broken record for {id32} in store")), "Broken");
        assert_eq!(hover_finding_label("conflicted", &format!("conflicted {id32} {digest64}")), "Conflicted");
        let collision = hover_finding_label("collision", &format!("collision {id32} {other32}"));
        assert_eq!(collision, "Collision");
        assert!(!collision.contains(&id32) && !collision.contains(&other32), "collision label leaks an id: {collision:?}");
        assert_eq!(
            hover_finding_label("mystery", &format!("probe record for {id32} in store")),
            "probe record for in store"
        );
        assert_eq!(
            hover_finding_label("mystery", &format!("probe ({id32}), abc12345 kept deadline alpha.md")),
            "probe kept deadline alpha.md",
            "wrapped 32-char and bare short ids strip; ordinary words/paths stay"
        );
        assert_eq!(
            hover_finding_label("mystery", &format!("probe {id32} {digest64} {other32}.json kept alpha.md")),
            "probe kept alpha.md",
            "deccy id, 64-hex digest, and <id>.json filename all strip from the fallback"
        );
        assert_eq!(
            hover_finding_label(
                "mystery",
                &format!(
                    "probe store/{id32} rationale/{id32}.md {id32}.md id={id32} record:{id32} {id32}/ {id32}-deadbeef blob{other32} sha256:{digest64} digests/{digest64} hash={digest64} pre{digest64}post /tmp/x/.deccy/rationale/{id32}.md: kept alpha.md rationale/notes.md deadline"
                )
            ),
            "probe kept alpha.md rationale/notes.md deadline",
            "tokens embedding a >=32 deccy run or a >=64 hex run anywhere strip whole; ordinary words/paths stay"
        );
        assert_eq!(hover_finding_label("mystery", &id32), "mystery", "id-only line falls back to the code");
    }

    #[test]
    fn arrowhead_zero_size_and_vertical_axis_are_finite() {
        let zero = arrowhead((8., 9.), (2., 3.), 0.);
        for corner in zero {
            assert_eq!(corner, (8., 9.), "zero-size triangle collapses to the apex");
        }
        let vertical = arrowhead((50., 70.), (50., 10.), 8.);
        assert_eq!(vertical[0], (50., 70.), "vertical apex");
        close_point(vertical[1], (46., 62.), EPS, "vertical left base corner");
        close_point(vertical[2], (54., 62.), EPS, "vertical right base corner");
        for corner in vertical {
            assert!(corner.0.is_finite() && corner.1.is_finite(), "finite vertical corner");
        }
    }

    #[test]
    fn neighbours_of_a_self_pin_edge_is_just_self() {
        let a = id('a');
        let model = synthetic_model(&[&a], &[(&a, &a)]);
        assert_eq!(neighbours(&model, &a), set(&[&a]), "self edge must not add a phantom neighbour");
        let layout = crate::layout::layout(&model);
        assert_eq!(layout.cards.len(), 1, "self edge still yields one card");
    }

    #[test]
    fn fixture_deccy_new_matches_the_stored_graph() {
        let root = std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../deccy-new"));
        // A sibling mount may exist without being a deccy store (e.g. a sandbox
        // mount of the repo tree): only run when `.deccy/nodes` actually loads,
        // otherwise `Model::load` panics on a store that was never there.
        let nodes = root.join(".deccy").join("nodes");
        if !nodes.is_dir() {
            println!("skipping fixture_deccy_new_matches_the_stored_graph: {} missing", nodes.display());
            return;
        }
        let model = Model::load(root).expect("load ../deccy-new fixture");
        assert!(model.nodes.len() >= 7, "node count");
        assert!(model.counts.decisions >= 5, "decision count");
        assert!(model.counts.connectors >= 2, "connector count");
        assert!(model.edges.len() >= 6, "edge count");

        let objective = "lmlpxunwzpxzqokxtzuwktzulkvumosy";
        let conn_decisions = "prlmzxwqvwvrupltqvmyorrmvmwpoqlk";
        let everything = "psopunyuvutxorswoquqkvsptxluplor";
        let conn_details = "yrokxxsmpmzxspunwtmwrwnklzwwrptn";
        let evaluated = "lztszpwmnprwouoxwvprkrmpknuwyvnr";
        let justified = "twvryzsruqxnsllwyvqourxzkmqsmpko";
        let dependencies = "vuwvtwsqtqnywxrzvpovmmqnyurswqvz";
        let original = [
            (objective, deccy::record::Kind::Decision),
            (conn_decisions, deccy::record::Kind::Connector),
            (everything, deccy::record::Kind::Decision),
            (conn_details, deccy::record::Kind::Connector),
            (evaluated, deccy::record::Kind::Decision),
            (justified, deccy::record::Kind::Decision),
            (dependencies, deccy::record::Kind::Decision),
        ];
        for (id, kind) in original {
            let node =
                model.nodes.get(id).unwrap_or_else(|| panic!("missing original node {id}"));
            assert_eq!(node.kind, kind, "kind of original node {id}");
        }

        let directed: BTreeSet<(&str, &str)> = model
            .edges
            .iter()
            .map(|edge| (edge.from.as_str(), edge.to.as_str()))
            .collect();
        for (from, to) in [
            (objective, conn_decisions),
            (conn_decisions, everything),
            (everything, conn_details),
            (conn_details, evaluated),
            (conn_details, justified),
            (conn_details, dependencies),
        ] {
            assert!(directed.contains(&(from, to)), "missing original edge {from} -> {to}");
        }

        let layout = crate::layout::layout(&model);
        assert_eq!(layout.cards.len(), model.nodes.len(), "card count");
        assert_eq!(layout.edges.len(), model.edges.len(), "edge geometry count");
    }

    #[test]
    fn centred_on_keeps_zoom_and_centres_rect() {
        let cases = [
            (
                Viewport::new(),
                Rect { x: 10., y: -20., w: 120., h: 40. },
                (800., 600.),
            ),
            (
                Viewport { pan: (57., -13.), zoom: 0.75 },
                Rect { x: -30., y: 200., w: 64., h: 18. },
                (640., 480.),
            ),
            (
                Viewport { pan: (-10., 4.), zoom: 2.5 },
                Rect { x: 2.5, y: 3.5, w: 1., h: 7. },
                (0., 0.),
            ),
        ];
        for (viewport, rect, pane) in cases {
            let result = viewport.centred_on(&rect, pane);
            assert_eq!(result.zoom, viewport.zoom, "centring must not change zoom");
            let centre = result.screen(rect.centre());
            close_point(centre, (pane.0 * 0.5, pane.1 * 0.5), 1e-3, "centred screen centre");
            assert!(centre.0.is_finite() && centre.1.is_finite(), "finite centred point");
            assert!(result.pan.0.is_finite() && result.pan.1.is_finite(), "finite pan");
        }
    }

    /// Wheel mapping: plain/⌘ scroll zooms (factor `zoom_factor(dy)` at the cursor; scroll-up
    /// zooms in), shift or horizontal-only scroll pans both axes, and dragging also pans.
    #[test]
    fn plain_vertical_scroll_zooms_by_vertical_delta() {
        assert!(matches!(
            scroll_intent(false, (0.0, 12.5)),
            ScrollIntent::Zoom(dy) if dy == 12.5
        ));
    }

    #[test]
    fn shift_scroll_pans_both_axes() {
        assert!(matches!(
            scroll_intent(true, (3.0, -4.0)),
            ScrollIntent::Pan((3.0, -4.0))
        ));
        assert!(matches!(
            scroll_intent(true, (0.0, 9.0)),
            ScrollIntent::Pan((0.0, 9.0))
        ));
    }

    #[test]
    fn horizontal_only_scroll_pans_even_without_shift() {
        assert!(matches!(
            scroll_intent(false, (7.0, 0.0)),
            ScrollIntent::Pan((7.0, 0.0))
        ));
    }

    #[test]
    fn diagonal_plain_scroll_still_zooms() {
        assert!(matches!(
            scroll_intent(false, (2.0, 5.0)),
            ScrollIntent::Zoom(dy) if dy == 5.0
        ));
    }

    #[test]
    fn zero_delta_scroll_is_a_no_op() {
        assert!(matches!(
            scroll_intent(false, (0.0, 0.0)),
            ScrollIntent::Zoom(dy) if dy == 0.0
        ));
        close(1.0025f32.powf(0.0), 1.0, EPS, "zero wheel step is a no-op zoom factor");
    }

    #[test]
    fn left_pane_width_is_the_initial_left_panel_size_not_a_graph_offset() {
        assert_eq!(crate::theme::LEFT_W, 300.);
        let view_src = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/view.rs")).expect("read view source");
        let production = view_src.split("\n#[cfg(test)]\nmod tests {").next().unwrap_or(&view_src);
        assert!(production.contains("theme::LEFT_W"), "view.rs must mount the left panel at its LEFT_W initial size");
        assert!(production.contains("pane_size("), "view.rs must provide pane_size for the graph fit");
        let ps_start = production.find("fn pane_size(").expect("pane_size");
        let ps = &production[ps_start..production[ps_start..].find("\n    fn ").map(|o| ps_start + o).unwrap_or(production.len())];
        assert!(ps.contains("graph_pane_bounds"), "Stage C: pane_size must read the measured graph bounds: {ps:?}");
        assert!(!ps.contains("panes.read") && !ps.contains("sizes()"), "Stage C: pane_size must not read the overlay centre slot: {ps:?}");
    }

    /// The generic `#[cfg(test)]` cut above stops at view.rs's test-only import (line 13),
    #[test]
    fn view_pane_geometry_is_the_full_graph_underlay() {
        let source = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/view.rs")).expect("read view source");
        let production = source.split("\n#[cfg(test)]\nmod tests {").next().expect("view production");
        assert!(production.contains("fn render(") && production.contains("fn pane_size("));
        let start = production.find("fn pane_size(").expect("pane_size");
        let pane_size = &production[start..production[start..].find("\n    fn ").map(|o| start+o).unwrap_or(production.len())];
        // Stage C: the graph is a full-size underlay behind the overlay panels,
        // so pane_size is the measured graph bounds (viewport-inset fallback),
        // independent of the diff left panel / rail widths.
        assert!(pane_size.contains("graph_pane_bounds"), "pane_size must read the measured graph bounds: {pane_size:?}");
        assert!(pane_size.contains("viewport_size()") && pane_size.contains("theme::TOOLBAR_H") && pane_size.contains("theme::STATUS_H"), "the fallback must inset toolbar/status: {pane_size:?}");
        for needle in ["rail_width(", "SPLIT_W", "sizes()", "panes.read", "pane_sizes"] {
            assert!(!pane_size.contains(needle), "pane_size must not read the centre slot or reconstruct pane width ({needle:?})");
        }
    }

    /// Card clicks change selection only; copying remains an explicit button/shortcut action.
    #[test]
    fn card_click_selects_without_copying_the_id() {
        let source = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/src/graph_pane.rs"
        ))
        .expect("read graph_pane source");
        let production = source
            .split("\n#[cfg(test)]\nmod tests {")
            .next()
            .expect("start of the graph_pane test module");
        let pane = production
            .split("fn render_pane(")
            .nth(1)
            .expect("render_pane function")
            .split("\nfn ")
            .next()
            .expect("end of render_pane");
        assert!(
            pane.contains("view.select("),
            "the card click handler must call `view.select(` only"
        );
        assert!(
            !pane.contains("select_and_copy"),
            "the card click handler must not copy the id via `select_and_copy`"
        );

        let actions =
            std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/actions.rs"))
                .expect("read actions source");
        let actions_production = actions
            .split("\n#[cfg(test)]\nmod tests {")
            .next()
            .expect("start of the actions test module");
        assert!(
            !actions_production.contains("fn select_and_copy"),
            "src/actions.rs must not define `select_and_copy` any more"
        );
        assert!(
            actions_production.contains("fn copy_id"),
            "src/actions.rs must keep `copy_id` for explicit copy actions"
        );
    }

    /// A pure squared-distance classifier: movement <= 4px (16px^2) is a click.
    #[test]
    fn is_click_splits_clicks_from_pans() {
        assert!(is_click((10.0, 20.0), (10.0, 20.0)), "same point is a click");
        assert!(is_click((0.0, 0.0), (3.0, 0.0)), "3px is a click");
        assert!(is_click((0.0, 0.0), (4.0, 0.0)), "4px is the boundary click");
        assert!(!is_click((0.0, 0.0), (5.0, 0.0)), "5px is a pan");
        assert!(
            !is_click((0.0, 0.0), (3.0, 3.0)),
            "squared distance 18 exceeds 16, so this is a pan"
        );

        assert!(is_click((0.0, 0.0), (-3.0, 0.0)), "-3px is a click");
        assert!(is_click((0.0, 0.0), (-4.0, 0.0)), "-4px is the boundary click");
        assert!(!is_click((0.0, 0.0), (-5.0, 0.0)), "-5px is a pan");
        assert!(
            !is_click((0.0, 0.0), (-3.0, -3.0)),
            "negative diagonal squared distance 18 is a pan"
        );
        assert_eq!(
            is_click((10.0, 20.0), (7.0, 17.0)),
            is_click((0.0, 0.0), (-3.0, -3.0)),
            "the classifier depends only on the delta"
        );
    }

    /// Background mouse-up clears selection/extras and search only on a click; the move path
    /// pans without clearing either selection or search state.
    #[test]
    fn background_mouse_up_clears_selection_and_search_only_for_clicks() {
        let source = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/src/graph_pane.rs"
        ))
        .expect("read graph_pane source");
        let production = source
            .split("\n#[cfg(test)]\nmod tests {")
            .next()
            .expect("start of graph_pane test module");
        let pane = production
            .split("fn render_pane(")
            .nth(1)
            .expect("render_pane function")
            .split("\nfn ")
            .next()
            .expect("end of render_pane");

        let move_start = pane.find(".on_mouse_move(").expect("surface on_mouse_move");
        let move_end = [
            pane.find(".on_mouse_up("),
            pane.find(".on_scroll("),
        ]
        .into_iter()
        .flatten()
        .filter(|&index| index > move_start)
        .min()
        .unwrap_or(pane.len());
        let move_handler = &pane[move_start..move_end];
        let up_start = pane.find(".on_mouse_up(").expect("surface on_mouse_up");
        let up_end = pane[up_start..]
            .find(".on_scroll(")
            .map(|index| up_start + index)
            .unwrap_or(pane.len());
        let up_handler = &pane[up_start..up_end];

        let click_check = up_handler.find("is_click(").expect("is_click call in mouse-up");
        let selection_clear = up_handler
            .find("selected = None")
            .or_else(|| up_handler.find("selected.take()"))
            .or_else(|| up_handler.find("clear_selection("))
            .expect("selection clear in mouse-up");
        assert!(
            click_check < selection_clear,
            "the click decision must gate the selection clear: {up_handler:?}"
        );
        assert!(
            up_handler.contains("clear_extras(") || up_handler.contains("clear_selection("),
            "a background click must clear rationale/record extras: {up_handler:?}"
        );
        assert!(
            up_handler.contains("search.active = false"),
            "a background click must leave search mode: {up_handler:?}"
        );

        assert!(
            move_handler.contains("viewport.pan"),
            "the move handler must still implement panning: {move_handler:?}"
        );
        for forbidden in ["selected = None", "selected.take()", "clear_selection(", "search.active = false"] {
            assert!(
                !move_handler.contains(forbidden),
                "panning must keep selection and search; move handler has {forbidden:?}: \
                 {move_handler:?}"
            );
        }
    }

    /// Card clicks select and stop propagation so the background click cannot deselect them;
    /// they also leave search mode and never copy the id.
    #[test]
    fn card_click_stops_propagation_and_exits_search() {
        let pane = stage3_pane_source();
        let real = stage3_real_card_source(&pane);

        // Match the card's left-press handler by its own call delimiters. The old gate
        // sliced from the first `.on_mouse_down(` to the second and forbade `copy_id`
        // in that span; once the menu (which legitimately copies the id) was added,
        // an inert middle-press handler could satisfy the gate by narrowing the span.
        let card_at = real.find(".on_mouse_down(").expect("card on_mouse_down");
        let card_down = stage4_call_source(&real[card_at..], ".on_mouse_down(");
        assert!(
            card_down.contains("MouseButton::Left"),
            "the card press must be the left-button handler: {card_down:?}"
        );
        for needle in ["view.select(", "stop_propagation", "search.active = false"] {
            assert!(
                card_down.contains(needle),
                "card on_mouse_down must contain {needle:?}: {card_down:?}"
            );
        }
        assert!(
            !card_down.contains("copy_id"),
            "card clicks must not copy the id (the context menu item may): {card_down:?}"
        );

        // The pane background shields the root handler but must clear search itself:
        // its left press starts a pan, and the click-release path exits search.
        let surface_at = pane
            .find(".id(\"graph-pane\")")
            .expect("graph pane surface");
        let surface = &pane[surface_at..];
        let down_at = surface.find(".on_mouse_down(").expect("surface on_mouse_down");
        let down = stage4_call_source(&surface[down_at..], ".on_mouse_down(");
        assert!(
            down.contains("MouseButton::Left")
                && down.contains("view.drag = Some(")
                && down.contains("stop_propagation"),
            "the pane background press must start a pan and stop propagation: {down:?}"
        );
        let up_at = surface.find(".on_mouse_up(").expect("surface on_mouse_up");
        let up = stage4_call_source(&surface[up_at..], ".on_mouse_up(");
        assert!(
            up.contains("search.active = false"),
            "a click on the pane background must exit search: {up:?}"
        );
    }

    /// Panning must keep search active: the root mouse-down handler deactivates search for
    /// any left press that bubbles to it, so graph presses must either stop propagation or
    /// be excluded by the root handler until the click/pan decision is made on mouse-up.
    #[test]
    fn graph_drag_must_not_exit_search_before_click_classification() {
        let pane_source = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/src/graph_pane.rs"
        ))
        .expect("read graph_pane source");
        let view_source = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/src/view.rs"
        ))
        .expect("read view source");
        let production = pane_source
            .split("\n#[cfg(test)]\nmod tests {")
            .next()
            .expect("start of graph_pane test module");
        let pane = production
            .split("fn render_pane(")
            .nth(1)
            .expect("render_pane function")
            .split("\nfn ")
            .next()
            .expect("end of render_pane");
        let surface_at = pane
            .find(".id(\"graph-pane\")")
            .expect("graph pane surface");
        let surface = &pane[surface_at..];
        let down_at = surface.find(".on_mouse_down(").expect("surface on_mouse_down");
        let surface_down = stage4_call_source(&surface[down_at..], ".on_mouse_down(");

        let render = view_source
            .split("fn render(")
            .nth(1)
            .expect("render function")
            .split("fn intent")
            .next()
            .expect("end of render");
        let key_down = render.find(".on_key_down(").expect("root on_key_down");
        let before_key_down = &render[..key_down];
        let root_down_start = before_key_down
            .rfind(".on_mouse_down(")
            .expect("root on_mouse_down");
        let root_down = &before_key_down[root_down_start..];

        let surface_shields_drag = surface_down.contains("stop_propagation");
        let root_skips_drag = root_down.contains("drag.is_none()")
            || root_down.contains("view.drag.is_none()");
        assert!(
            surface_shields_drag || root_skips_drag,
            "a graph press bubbles to the root mouse-down handler, which exits search on \
             any left press; without shielding, even a pan exits search before mouse-up. \
             surface down: {surface_down:?}; root down: {root_down:?}"
        );
    }

    #[test]
    fn scroll_pan_flips_the_horizontal_axis() {
        assert_eq!(scroll_pan((3.0, -4.0)), (3.0, 4.0));
        assert_eq!(scroll_pan((7.0, 0.0)), (7.0, 0.0));
        assert_eq!(scroll_pan((0.0, 5.0)), (0.0, -5.0));
        assert_eq!(scroll_pan((-2.0, 1.0)), (-2.0, -1.0));
    }

    #[test]
    fn drag_centre_follows_the_cursor_scaled_by_zoom() {
        let start = (100.0, 200.0);
        let press = (10.0, 20.0);
        let zoom1 = drag_centre(start, press, (40.0, 60.0), 1.0);
        close_point(zoom1, (130.0, 240.0), EPS, "zoom 1 moves by the screen delta");
        let zoom2 = drag_centre(start, press, (40.0, 60.0), 2.0);
        close_point(zoom2, (115.0, 220.0), EPS, "zoom 2 halves the world delta");
        let still = drag_centre(start, press, press, 1.7);
        close_point(still, start, EPS, "zero screen delta keeps the original centre");
        let backwards = drag_centre(start, press, (-10.0, -5.0), 1.0);
        close_point(backwards, (80.0, 175.0), EPS, "negative screen delta moves backwards");

        let unclamped = drag_centre(start, (0.0, 0.0), (35.0, 35.0), 0.1);
        close_point(unclamped, (450.0, 550.0), EPS, "zoom above the 0.05 floor scales unclamped");
        let low = drag_centre(start, (0.0, 0.0), (35.0, 35.0), 0.01);
        close_point(low, (3600.0, 3700.0), 0.01, "zoom below 0.05 must stay unclamped");
        let extreme_low = drag_centre(start, (0.0, 0.0), (35.0, 35.0), 0.0001);
        close_point(extreme_low, (350100.0, 350200.0), 0.1, "any tiny positive zoom scales unclamped");
        let high = drag_centre(start, (0.0, 0.0), (25.0, 25.0), 10.0);
        close_point(high, (102.5, 202.5), EPS, "zoom above 2.5 must stay unclamped");
        let nan = drag_centre(start, press, (40.0, 60.0), f32::NAN);
        let zero = drag_centre(start, press, (40.0, 60.0), 0.0);
        close_point(zero, (130.0, 240.0), EPS, "invalid zoom falls back to 1.0");
        for (label, point) in [
            ("zoom 1", zoom1),
            ("zoom 2", zoom2),
            ("still", still),
            ("backwards", backwards),
            ("low zoom", low),
            ("extreme low zoom", extreme_low),
            ("high zoom", high),
            ("nan zoom", nan),
            ("zero zoom fallback", zero),
        ] {
            assert!(
                point.0.is_finite() && point.1.is_finite(),
                "{label} produced a non-finite centre: {point:?}"
            );
        }
    }

    #[test]
    fn card_press_starts_a_card_drag_and_keeps_selection() {
        let source = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/src/graph_pane.rs"
        ))
        .expect("read graph_pane source");
        let production = source
            .split("\n#[cfg(test)]\nmod tests {")
            .next()
            .expect("start of the graph_pane test module");
        let pane = production
            .split("fn render_pane(")
            .nth(1)
            .expect("render_pane function")
            .split("\nfn ")
            .next()
            .expect("end of render_pane");
        let card_start = pane.find(".on_mouse_down(").expect("card on_mouse_down");
        let surface_start = pane[card_start + 1..]
            .find(".on_mouse_down(")
            .map(|index| card_start + 1 + index)
            .expect("surface on_mouse_down after the card handler");
        let handler = &pane[card_start..surface_start];
        for needle in [
            "card_drag = Some(CardDrag",
            "start_centre",
            "rect.centre()",
            "start_screen",
            "view.select(",
            "stop_propagation",
        ] {
            assert!(
                handler.contains(needle),
                "card press must contain {needle:?}: {handler:?}"
            );
        }
        assert!(
            !handler.contains("view.drag = Some("),
            "a card press must begin a card drag, not a background pan: {handler:?}"
        );
        // Stage B: free card dragging exists only in flow mode. The drag
        // assignment must be gated on `!view.group_by_type` (or an equivalent
        // grouped-else branch), while selection above stays unconditional.
        let compact: String = handler.chars().filter(|ch| !ch.is_whitespace()).collect();
        let drag_at = compact
            .find("card_drag=Some(CardDrag")
            .expect("card_drag assignment in handler");
        let window = &compact[drag_at.saturating_sub(160)..drag_at];
        assert!(
            window.contains("!view.group_by_type")
                || window.contains("ifview.group_by_type")
                || compact.contains("!view.group_by_type"),
            "the card-drag assignment must be gated by group_by_type (flow only): {handler:?}"
        );
        let select_at = compact.find("view.select(").expect("select in handler");
        assert!(
            select_at < drag_at,
            "selection must happen before/outside the flow-only drag gate: {handler:?}"
        );
    }

    #[test]
    fn mouse_move_drags_only_after_the_click_threshold() {
        let source = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/src/graph_pane.rs"
        ))
        .expect("read graph_pane source");
        let production = source
            .split("\n#[cfg(test)]\nmod tests {")
            .next()
            .expect("start of the graph_pane test module");
        let pane = production
            .split("fn render_pane(")
            .nth(1)
            .expect("render_pane function")
            .split("\nfn ")
            .next()
            .expect("end of render_pane");
        let move_start = pane.find(".on_mouse_move(").expect("surface on_mouse_move");
        let move_end = [
            pane.find(".on_mouse_up("),
            pane.find(".on_scroll("),
        ]
        .into_iter()
        .flatten()
        .filter(|&index| index > move_start)
        .min()
        .unwrap_or(pane.len());
        let move_handler = &pane[move_start..move_end];

        let click = move_handler.find("is_click(").expect("is_click in the move handler");
        let moved = ["moved = true", "moved = !", ".moved = "]
            .iter()
            .filter_map(|needle| move_handler.find(needle))
            .min()
            .expect("moved assignment in the move handler");
        let computed = move_handler.find("drag_centre(").expect("drag_centre in the move handler");
        let insert = move_handler
            .find("positions.insert(")
            .expect("manual position write in the move handler");
        assert!(
            click < insert && moved < insert,
            "positions.insert must only run after the click threshold sets moved: {move_handler:?}"
        );
        assert!(
            computed < insert,
            "the stored centre must come from drag_centre, before positions.insert: \
             {move_handler:?}"
        );
        assert_eq!(
            move_handler.matches("positions.insert(").count(),
            1,
            "the move handler must write the manual position only in the moved branch: \
             {move_handler:?}"
        );
        let stale = move_handler
            .find("pressed_button != Some(MouseButton::Left)")
            .expect("stale-release check in the move handler");
        assert!(
            move_handler[stale..].contains("card_drag = None"),
            "a button-less move must drop card_drag as well as the stale drag: {move_handler:?}"
        );

        let up_start = pane.find(".on_mouse_up(").expect("surface on_mouse_up");
        let up_end = pane[up_start..]
            .find(".on_scroll(")
            .map(|index| up_start + index)
            .unwrap_or(pane.len());
        let up_handler = &pane[up_start..up_end];
        assert!(
            up_handler.contains("card_drag = None"),
            "mouse-up must always clear card_drag: {up_handler:?}"
        );
        for forbidden in ["positions.insert(", "positions.remove(", "drag_centre("] {
            assert!(
                !up_handler.contains(forbidden),
                "mouse-up must never write manual positions; found {forbidden:?}: {up_handler:?}"
            );
        }
    }

    #[test]
    fn dragged_card_renders_last_while_dragging() {
        let source = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/src/graph_pane.rs"
        ))
        .expect("read graph_pane source");
        let production = source
            .split("\n#[cfg(test)]\nmod tests {")
            .next()
            .expect("start of the graph_pane test module");
        let pane = production
            .split("fn render_pane(")
            .nth(1)
            .expect("render_pane function")
            .split("\nfn ")
            .next()
            .expect("end of render_pane");
        let ordered = pane
            .find("Vec<&Card>")
            .expect("ordered Vec<&Card> of card references in render_pane");
        let sorter = ["sort_by_key(", "sort_by(", "partition("]
            .iter()
            .filter_map(|needle| pane.find(needle))
            .min()
            .expect("sort or partition that puts the dragged card last");
        assert!(
            ordered < sorter,
            "the Vec<&Card> at {ordered} must be ordered by the sorter at {sorter}"
        );
        let order_code = &pane[sorter..(sorter + 600).min(pane.len())];
        assert!(
            order_code.contains("card_drag") && order_code.contains("id"),
            "the ordering key must compare card ids to card_drag.id: {order_code:?}"
        );
        assert!(
            pane[ordered..].contains("for card in "),
            "render_pane must iterate the ordered cards, not the raw layout.cards"
        );
    }

    #[test]
    fn zoom_factor_makes_scroll_up_zoom_in() {
        assert_eq!(zoom_factor(0.0), 1.0);
        assert!(zoom_factor(-10.0) > 1.0);
        assert!(zoom_factor(10.0) < 1.0);
        assert!((zoom_factor(-40.0) * zoom_factor(40.0) - 1.0).abs() < 1e-4);
        assert!(zoom_factor(-100.0) > 1.2);
    }

    #[test]
    fn cards_chip_stale_and_drift_and_tint_the_border() {
        let source = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/src/graph_pane.rs"
        ))
        .expect("read graph_pane source");
        let production = source
            .split("\n#[cfg(test)]\nmod tests {")
            .next()
            .expect("start of the graph_pane test module");
        let pane = production
            .split("fn render_pane(")
            .nth(1)
            .expect("render_pane function");
        let node_at = pane
            .find("let Some(node) = model.nodes.get(&card.id)")
            .expect("non-ghost card block");
        let card = &pane[node_at..];
        let badges = card
            .find("card_badges(")
            .expect("card_badges call in the card block");
        let selected = card
            .find("view.is_selected(")
            .or_else(|| card.find("view.selected.as_deref() == Some(card.id.as_str())"))
            .expect("selection branch in the card block");
        let accent = card[selected..]
            .find("border_color(*theme::ACCENT)")
            .expect("ACCENT selection border")
            + selected;
        let handler = card.find(".on_mouse_down(").expect("card click handler");
        assert!(
            selected < accent && accent < badges,
            "the ACCENT selection branch at {accent} must stay before badge tinting at {badges}"
        );
        assert!(
            badges < handler,
            "card_badges at {badges} must be in the card render block before the handler at {handler}"
        );
        let border_code = &card[badges..handler];
        let border_at = border_code
            .find("border_color(")
            .expect("border colour set from the badge list");
        let tint_code = &border_code[..border_at];
        assert!(
            tint_code.contains("badges")
                && (tint_code.contains("else") || tint_code.contains("if !")),
            "badge border must be conditional and use the badge list: {tint_code:?}"
        );
        // Chips are gone from the card face: badges now only tint the border
        // (outside diff mode), they are not rendered as Tag chips.
        assert!(
            border_code.contains("*theme::WARN"),
            "the badge border tint must use theme::WARN: {border_code:?}"
        );
        let face_end = card.find("HoverCard::new(").unwrap_or(card.len());
        assert!(
            !card[..face_end].contains("Tag::custom("),
            "no badge chip Tag is rendered on the card face: {:?}",
            &card[..face_end]
        );
    }

    #[test]
    fn stale_edges_are_dashed_and_warn() {
        use crate::layout::EdgeFlags;

        let source = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/src/graph_pane.rs"
        ))
        .expect("read graph_pane source");
        let production = source
            .split("\n#[cfg(test)]\nmod tests {")
            .next()
            .expect("start of the graph_pane test module")
            .lines()
            .map(|line| line.split("//").next().unwrap_or(""))
            .collect::<Vec<_>>()
            .join("\n");
        let dashed = production
            .lines()
            .find(|line| line.trim_start().starts_with("dashed:"))
            .expect("dashed edge assignment in render_pane");
        let tokens: String = dashed.chars().filter(|c| !c.is_whitespace()).collect();
        assert!(
            tokens.contains("flags.stale"),
            "the dashed expression must read stale from the edge flags: {tokens:?}"
        );
        assert!(!tokens.contains("edge.stale"), "styling must not look up VisEdge: {tokens:?}");

        let stale = EdgeFlags { stale: true, ..Default::default() };
        let bright = edge_color_flags(stale, false);
        assert_eq!(bright, *theme::WARN, "a stale, undimmed edge must be WARN: {bright:?}");
        // Generic (no-selection) dimming still halves alpha; the stronger
        // selected-outside edge strength is pinned separately in Stage B tests.
        let dim = edge_color_flags(stale, true);
        close(dim.a, bright.a * 0.5, EPS, "a generically dimmed stale edge must halve its alpha");
        assert!(dim.a < bright.a, "dimming must lower alpha from {bright:?}, got {dim:?}");
    }

    #[test]
    fn searched_badged_cards_keep_the_accent_border() {
        let source = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/src/graph_pane.rs"
        ))
        .expect("read graph_pane source");
        let production = source
            .split("\n#[cfg(test)]\nmod tests {")
            .next()
            .expect("start of the graph_pane test module");
        let pane = production
            .split("fn render_pane(")
            .nth(1)
            .expect("render_pane function");
        let from = pane
            .find("let badges = card_badges(node)")
            .expect("card badge block");
        let to = from
            + pane[from..]
                .find(".on_mouse_down(")
                .expect("card click handler");
        let tint = pane[from..to]
            .lines()
            .find(|line| line.contains("border_color(*theme::WARN)"))
            .expect("WARN border tint in the card block");
        let before_tint: String = pane[from..to]
            .lines()
            .take_while(|line| !line.contains("border_color(*theme::WARN)"))
            .collect();
        assert!(
            before_tint.contains("search_ring") && before_tint.contains("!selected"),
            "{tint:?} must be gated on both selection and search: {before_tint:?}"
        );
    }

    #[test]
    fn edges_style_from_geometry_flags() {
        use crate::layout::EdgeFlags;

        let source = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/src/graph_pane.rs"
        ))
        .expect("read graph_pane source");
        let production = source
            .split("\n#[cfg(test)]\nmod tests {")
            .next()
            .expect("start of the graph_pane test module")
            .lines()
            .map(|line| line.split("//").next().unwrap_or(""))
            .collect::<Vec<_>>()
            .join("\n");
        let pane = production
            .split("fn render_pane(")
            .nth(1)
            .expect("render_pane function");
        for needle in ["geometry.flags", "edge_color_flags("] {
            assert!(pane.contains(needle), "render_pane must use {needle:?}: {pane:?}");
        }
        assert!(
            !pane.contains("model.edges.iter().find"),
            "edge styling must never look up VisEdge from the model: {pane:?}"
        );
        let dashed = pane
            .lines()
            .find(|line| line.trim_start().starts_with("dashed:"))
            .expect("dashed edge assignment in render_pane");
        let tokens: String = dashed.chars().filter(|c| !c.is_whitespace()).collect();
        assert!(tokens.contains("flags.stale"), "dashed must come from flags: {tokens:?}");

        let cases = [
            (EdgeFlags::default(), *theme::EDGE, "plain"),
            (EdgeFlags { unpinned: true, ..Default::default() }, *theme::MUTED, "unpinned"),
            (EdgeFlags { stale: true, ..Default::default() }, *theme::WARN, "stale"),
            (EdgeFlags { cycle: true, ..Default::default() }, *theme::DANGER, "cycle"),
            (EdgeFlags { dangling: true, ..Default::default() }, *theme::DANGER, "dangling"),
            (EdgeFlags { stale: true, cycle: true, ..Default::default() }, *theme::DANGER, "stale cycle"),
        ];
        for (flags, expected, name) in cases {
            let bright = edge_color_flags(flags, false);
            assert_eq!(bright, expected, "{name} edge colour");
            let dim = edge_color_flags(flags, true);
            close(dim.a, bright.a * 0.5, EPS, &format!("{name} generic dimmed alpha (no-selection path)"));
        }
    }

    #[test]
    fn card_painting_uses_settings_colour_and_contrast_text() {
        let source = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/src/graph_pane.rs"
        ))
        .expect("read graph_pane source");
        let production = source
            .split("\n#[cfg(test)]\nmod tests {")
            .next()
            .expect("start of the graph_pane test module")
            .lines()
            .map(|line| line.split("//").next().unwrap_or(""))
            .collect::<Vec<_>>()
            .join("\n");
        let pane = production
            .split("fn render_pane(")
            .nth(1)
            .expect("render_pane function")
            .split("\nfn ")
            .next()
            .expect("end of render_pane");

        let color_at = pane
            .find("settings::color_for(")
            .expect("card background must use settings::color_for");
        let start = pane[..color_at].rfind('\n').map(|index| index + 1).unwrap_or(0);
        let mut end = pane.len();
        for (seen, (index, _)) in pane[start..].match_indices('\n').enumerate() {
            if seen == 30 {
                end = start + index + 1;
                break;
            }
        }
        let around = &pane[start..end];
        for needle in ["view.settings", "node.kind_type", ".bg(", "theme::PANEL"] {
            assert!(
                around.contains(needle),
                "card background must use the node colour with an existing fallback: {needle:?}"
            );
        }
        assert!(
            pane.contains("settings::contrast_text("),
            "card text colour must use settings::contrast_text"
        );
        assert!(pane.contains(".text_color("), "card text must set a text colour");
        assert!(
            !around.contains(".unwrap(") && !around.contains(".expect("),
            "a missing colour must fall back without panicking: {around:?}"
        );
    }

    /// Stage 3 gates read only render_pane's production body; the test module itself
    /// must never be able to satisfy a source-level assertion.
    fn stage3_pane_source() -> String {
        let source = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/src/graph_pane.rs"
        ))
        .expect("read graph_pane source");
        let production = source
            .split("\n#[cfg(test)]\nmod tests {")
            .next()
            .expect("start of graph_pane test module")
            .lines()
            .map(|line| line.split("//").next().unwrap_or(""))
            .collect::<Vec<_>>()
            .join("\n");
        production
            .split("fn render_pane(")
            .nth(1)
            .expect("render_pane function")
            .split("\nfn ")
            .next()
            .expect("end of render_pane")
            .to_string()
    }

    fn stage3_call_source<'a>(source: &'a str, marker: &str) -> Option<&'a str> {
        let at = source.find(marker)?;
        let open = at + marker.len() - 1;
        let mut depth = 0i32;
        for (offset, ch) in source[open..].char_indices() {
            match ch {
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth == 0 {
                        return Some(&source[at..open + offset + 1]);
                    }
                }
                _ => {}
            }
        }
        None
    }

    /// The real-card branch starts at the node lookup; ghosts branch off above it.
    fn stage3_real_card_source<'a>(pane: &'a str) -> &'a str {
        let at = pane
            .find("let Some(node) = model.nodes.get(&card.id)")
            .expect("real-card branch in render_pane");
        &pane[at..]
    }

    /// Stage-B helpers: production source with line comments stripped (so a
    /// commented-out call cannot satisfy a pin), whitespace-free compaction for
    /// spelling-tolerant token checks, and one free function's body.
    fn stage_b_production() -> String {
        let source = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/src/graph_pane.rs"
        ))
        .expect("read graph_pane source");
        source
            .split("\n#[cfg(test)]\nmod tests {")
            .next()
            .expect("start of graph_pane test module")
            .lines()
            .map(|line| line.split("//").next().unwrap_or(""))
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn stage_b_compact(s: &str) -> String {
        s.chars().filter(|ch| !ch.is_whitespace()).collect()
    }

    fn stage_b_contains_any(haystack: &str, needles: &[&str]) -> bool {
        needles.iter().any(|needle| haystack.contains(needle))
    }

    fn stage_b_fn_body<'a>(src: &'a str, marker: &str) -> &'a str {
        let at = src
            .find(marker)
            .unwrap_or_else(|| panic!("missing {marker:?} in production source"));
        let rest = &src[at..];
        let after = &rest[marker.len()..];
        let end = ["\nfn ", "\npub(crate) fn ", "\npub fn ", "\nstruct ", "\nimpl ", "\n#[derive"]
            .iter()
            .filter_map(|end_marker| after.find(end_marker).map(|offset| offset + marker.len()))
            .min()
            .unwrap_or(rest.len());
        &rest[..end]
    }

    /// HoverCard is Styled: the absolute geometry lives on the wrapper, while the
    /// card element itself becomes the full-size trigger. Content must carry the
    /// details the clipped card cannot show (full title, humanized findings,
    /// badges). Stage B supersedes the old contract: no digest, no node id/short,
    /// no Tag pills in the hover content, and a TEXT_LARGE title.
    #[test]
    fn stage3_real_cards_wrap_the_card_in_a_positioned_hover_card() {
        let pane = stage3_pane_source();
        let real = stage3_real_card_source(&pane);
        let hover_at = real
            .find("HoverCard::new(")
            .unwrap_or_else(|| panic!("real cards must be wrapped in a HoverCard: {real:?}"));
        let end = real[hover_at..]
            .find("surface = surface.child(")
            .map(|offset| hover_at + offset)
            .unwrap_or(real.len());
        let hover = &real[hover_at..end];
        let trigger_at = hover
            .find(".trigger(")
            .unwrap_or_else(|| panic!("the HoverCard needs the card as its trigger: {hover:?}"));
        let wrapper = &hover[..trigger_at];
        let trigger_style = stage3_call_source(hover, ".trigger_style(")
            .unwrap_or_else(|| panic!("the card geometry must be a trigger_style call: {hover:?}"));

        for geometry in [".absolute()", ".left(", ".top(", ".w(", ".h("] {
            assert!(
                trigger_style.contains(geometry),
                "the card geometry ({geometry}) must be inside trigger_style, not on the popover: \
                 {trigger_style:?}"
            );
            assert_eq!(
                wrapper.matches(geometry).count(),
                1,
                "the card geometry ({geometry}) must appear only on the trigger container: \
                 {wrapper:?}"
            );
        }
        assert!(
            wrapper.contains(".anchor(")
                && (wrapper.contains("Anchor::BottomCenter")
                    || wrapper.contains("Anchor::BottomLeft")
                    || wrapper.contains("Anchor::BottomRight")),
            "the popover must anchor to the trigger's bottom edge and sit above a card near \
             the pane bottom: {wrapper:?}"
        );
        for pointer in [".on_mouse_down(", ".on_click("] {
            assert!(
                !wrapper.contains(pointer),
                "pointer handlers must stay on the card trigger, not the wrapper: {wrapper:?}"
            );
        }

        let trigger = stage3_call_source(hover, ".trigger(")
            .unwrap_or_else(|| panic!("trigger call missing: {hover:?}"));
        assert!(
            trigger.contains("element"),
            "the card element must be the HoverCard trigger: {trigger:?}"
        );
        for geometry in [".absolute()", ".left(", ".top(", ".w(", ".h("] {
            assert!(
                !trigger.contains(geometry),
                "the card trigger must not repeat the wrapper geometry ({geometry}): {trigger:?}"
            );
        }

        let content = stage3_call_source(hover, ".content(")
            .unwrap_or_else(|| panic!("the HoverCard needs a content builder: {hover:?}"));
        let lower = content.to_lowercase();
        for (needle, why) in [
            ("node.kind", "kind"),
            ("kind_label", "kind label"),
            ("kind_type", "type"),
            ("node.title", "full title"),
            ("finding", "findings summary"),
            ("badge", "badges"),
        ] {
            if why == "kind label" && lower.contains("node.kind") {
                continue;
            }
            assert!(
                lower.contains(needle),
                "hover content must include the {why} ({needle}): {content:?}"
            );
        }

        // Stage B: the digest is gone from the tooltip entirely, the title is
        // TEXT_LARGE, and the content uses no Tag pills and no ids.
        assert!(
            !lower.contains("digest"),
            "hover content must not show a digest any more: {content:?}"
        );
        assert!(
            content.contains("theme::TEXT_LARGE"),
            "hover title must be TEXT_LARGE: {content:?}"
        );
        assert!(
            !content.contains("Tag::"),
            "hover content must not use Tag pills (plain coloured text instead): {content:?}"
        );
        for banned in ["node.id", "node.short", ".short"] {
            assert!(
                !content.contains(banned),
                "hover content must not contain the node id/short ({banned:?}): {content:?}"
            );
        }
        assert!(
            real.contains("hover_finding_label("),
            "hover findings must be built through hover_finding_label (humanized, id-free): {real:?}"
        );

        // The component defaults are 0.6s open / 0.3s close; leave them untouched rather
        // than re-specifying a duration in the wrong unit.
        assert!(
            !hover.contains(".open_delay(") && !hover.contains(".close_delay("),
            "the card must keep the HoverCard defaults (0.6s/0.3s): {hover:?}"
        );
    }

    /// Ghosts keep their old, unpadded rendering and their absolute geometry, but never
    /// get a HoverCard: there is no node data to summarise.
    #[test]
    fn stage3_ghost_cards_keep_their_geometry_without_a_hover_card() {
        let pane = stage3_pane_source();
        let element_at = pane
            .find("let mut element = div()")
            .expect("card element creation in render_pane");
        // render_pane has an earlier ghost-collection loop; the branch that renders
        // ghost cards sits after the element is created.
        let ghost_at = pane[element_at..]
            .find("if card.ghost {")
            .map(|offset| element_at + offset)
            .expect("ghost card branch in render_pane");
        let shared = &pane[element_at..ghost_at];
        for geometry in [".absolute()", ".left(", ".top(", ".w(", ".h("] {
            assert!(
                !shared.contains(geometry),
                "the shared card div must not carry {geometry}; real cards put it on the \
                 HoverCard wrapper and ghosts put it on their own element: {shared:?}"
            );
        }

        let continue_at = pane[ghost_at..]
            .find("continue;")
            .map(|offset| ghost_at + offset)
            .expect("end of the ghost branch");
        let ghost = &pane[ghost_at..continue_at];
        assert!(
            !ghost.contains("HoverCard"),
            "ghost cards must not get a hover card: {ghost:?}"
        );
        for geometry in [".absolute()", ".left(", ".top(", ".w(", ".h("] {
            assert!(
                ghost.contains(geometry),
                "ghost cards must keep their absolute geometry ({geometry}): {ghost:?}"
            );
        }
        assert!(
            ghost.contains("missing") && ghost.contains("surface = surface.child(element)"),
            "ghost cards must keep their missing label and render path: {ghost:?}"
        );
    }

    /// Selecting and dragging are still owned by the card element; the wrapper only
    /// decides when to show the popover.
    #[test]
    fn stage3_card_press_still_selects_and_starts_the_drag() {
        let pane = stage3_pane_source();
        let real = stage3_real_card_source(&pane);
        let down_at = real
            .find(".on_mouse_down(")
            .expect("card on_mouse_down in the real-card branch");
        let hover_at = real
            .find("HoverCard::new(")
            .unwrap_or_else(|| panic!("real cards must be wrapped in a HoverCard: {real:?}"));
        let end = real[hover_at..]
            .find("surface = surface.child(")
            .map(|offset| hover_at + offset)
            .unwrap_or(real.len());
        let handler = &real[down_at..hover_at.min(end)];
        for needle in [
            "card_drag = Some(CardDrag",
            "start_centre",
            "view.select(",
            "stop_propagation()",
        ] {
            assert!(
                handler.contains(needle),
                "the card press must still contain {needle:?}: {handler:?}"
            );
        }
        assert!(
            !real[hover_at..end].contains("on_mouse_down("),
            "the hover wrapper must not take over the card press: {real}"
        );
        // Stage B: the drag start inside the handler is flow-only; a grouped
        // press still selects (above) but must not assign card_drag.
        let compact: String = handler.chars().filter(|ch| !ch.is_whitespace()).collect();
        assert!(
            compact.contains("!view.group_by_type") || compact.contains("ifview.group_by_type"),
            "the card press handler must gate card_drag on group_by_type: {handler:?}"
        );
    }

    /// The trigger is still the card: selection/search rings, badges, dimming and the
    /// hover border must remain on the element inside the wrapper, not be lost to it.
    #[test]
    fn stage3_card_visual_states_stay_on_the_trigger() {
        let pane = stage3_pane_source();
        let real = stage3_real_card_source(&pane);
        let down_at = real
            .find(".on_mouse_down(")
            .expect("card press handler in the real-card branch");
        let styled = &real[..down_at];
        for (needle, why) in [
            ("search_ring(view, model, &card.id)", "search ring"),
            ("border_2()", "selected/search ring border"),
            ("theme::ACCENT", "accent selection border"),
            ("card_badges(node)", "badges"),
            ("theme::WARN", "badge tint"),
            ("node_dimmed(view, model, &card.id)", "dimming stays the != Bright gate"),
            ("dim_level(view, model, &card.id)", "three-level dimming"),
            ("DimLevel::DiffDim", "diff-overlay dim level"),
            ("theme::DIFF_DIM_OPACITY", "diff-overlay opacity 0.25"),
            ("opacity(0.55)", "generic (no-selection) dim opacity stays 0.55"),
            (".hover(|style| style.border_color(*theme::ACCENT))", "hover border"),
        ] {
            assert!(
                styled.contains(needle),
                "the card trigger must keep its {why} ({needle:?}): {styled:?}"
            );
        }

        let element_at = pane
            .find("let mut element = div()")
            .expect("card element creation");
        let ghost_at = pane[element_at..]
            .find("if card.ghost {")
            .map(|offset| element_at + offset)
            .expect("ghost branch");
        let continue_at = pane[ghost_at..]
            .find("continue;")
            .map(|offset| ghost_at + offset)
            .expect("end of ghost branch");
        let ghost = &pane[ghost_at..continue_at];
        for needle in [
            "node_dimmed(view, model, &card.id)",
            "opacity(0.55)",
            ".hover(|style| style.border_color(*theme::ACCENT))",
            "Label::new(\"missing\")",
        ] {
            assert!(
                ghost.contains(needle),
                "ghost cards must keep {needle:?}: {ghost:?}"
            );
        }
    }

    /// Headless geometry check for the widget contract the source gates rely on:
    /// `trigger_style` places the card in the pane, and the popover anchors to that
    /// laid-out trigger. If the absolute geometry were on HoverCard's own `style`
    /// (the popover), these bounds would sit at the pane origin instead.
    struct HoverGeometryHarness;

    impl Render for HoverGeometryHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().child(
                HoverCard::new("stage3-headless-hover-card")
                    .appearance(false)
                    .open_delay(std::time::Duration::ZERO)
                    .anchor(Anchor::BottomCenter)
                    .trigger_style(
                        StyleRefinement::default()
                            .absolute()
                            .left(px(180.))
                            .top(px(140.))
                            .w(px(240.))
                            .h(px(90.)),
                    )
                    .trigger(
                        div()
                            .size_full()
                            .h(px(90.))
                            .p(px(6.))
                            .rounded(px(4.))
                            .bg(gpui::rgb(0x222222))
                            .border_1()
                            .overflow_hidden()
                            .on_mouse_down(MouseButton::Left, |_, _, _| {})
                            .debug_selector(|| "stage3-headless-card-trigger".into())
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.))
                                    .child("short")
                                    .child("badge"),
                            )
                            .child(div().child("full card title")),
                    )
                    .content(move |_, _, _| {
                        div()
                            .w(px(160.))
                            .h(px(60.))
                            .debug_selector(|| "stage3-headless-hover-content".into())
                    }),
            )
        }
    }

    #[gpui::test]
    fn stage3_hover_card_popover_anchors_to_the_laid_out_trigger(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(|cx| {
            gpui::init(cx);
            gpui::component::init(cx);
            crate::theme::install(cx);
        });
        let (_, view) = cx.add_window_view(|_, _| HoverGeometryHarness);
        view.update(|window, cx| window.draw(cx).clear(cx));
        view.simulate_mouse_move(point(px(200.), px(170.)), None, Default::default());
        view.run_until_parked();
        view.update(|window, cx| {
            window.draw(cx).clear(cx);
            window.draw(cx).clear(cx);
        });

        let card = view
            .debug_bounds("stage3-headless-card-trigger")
            .expect("the card trigger must be laid out in the pane");
        let popover = view
            .debug_bounds("stage3-headless-hover-content")
            .expect("hovering the card must open the HoverCard popover");
        let (card_x, card_y, card_w, card_h) = (
            f32::from(card.origin.x),
            f32::from(card.origin.y),
            f32::from(card.size.width),
            f32::from(card.size.height),
        );
        let (pop_x, pop_y, pop_w, pop_h) = (
            f32::from(popover.origin.x),
            f32::from(popover.origin.y),
            f32::from(popover.size.width),
            f32::from(popover.size.height),
        );
        assert!(
            (card_x - 180.).abs() <= 1.
                && (card_y - 140.).abs() <= 1.
                && (card_w - 240.).abs() <= 1.
                && (card_h - 90.).abs() <= 1.,
            "trigger_style must place the card at (180,140) at 240x90 (the w/h pinned there): \
             ({card_x},{card_y}) {card_w}x{card_h}"
        );
        assert!(
            pop_x > 0. && pop_y > 0.,
            "the popover must not render at the pane origin: \
             ({pop_x},{pop_y}) {pop_w}x{pop_h}, card ({card_x},{card_y}) {card_w}x{card_h}"
        );
        // BottomCenter aligns the popover's horizontal centre with the card's and anchors
        // it to the trigger's bottom edge, so it opens above a card near the pane bottom.
        let card_centre_x = card_x + card_w * 0.5;
        let pop_centre_x = pop_x + pop_w * 0.5;
        assert!(
            (card_centre_x - pop_centre_x).abs() <= 2.,
            "BottomCenter must align the popover with the card, not the pane origin: \
             card centre {card_centre_x}, popover centre {pop_centre_x}"
        );
        assert!(
            (pop_y + pop_h <= card_y + 2.) || (pop_y >= card_y + card_h - 2.),
            "the popover must sit beside the card, not over it or at the origin: \
             popover ({pop_x},{pop_y}) {pop_w}x{pop_h}, card ({card_x},{card_y}) {card_w}x{card_h}"
        );
    }

    /// Faithful branch-switch harness: same structure `render_pane` builds per card
    /// (HoverCard + `trigger_style` absolute geometry + `size_full` card with two text
    /// rows, versus the plain absolute card rendered while any drag is active), at a
    /// fixed 240x90 geometry whose content is shorter than 90px. The painted card must
    /// keep the pinned height in every branch: idle, hover-open, pressed, mid-drag, and
    /// after release, across repeated drags (no accumulation).
    struct CardBranchHarness {
        dragging: bool,
        left: f32,
        top: f32,
    }

    impl Render for CardBranchHarness {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let (left, top) = (px(self.left), px(self.top));
            let card = |cx: &mut Context<Self>| {
                div()
                    .size_full()
                    .h(px(90.))
                    .p(px(6.))
                    .rounded(px(4.))
                    .bg(gpui::rgb(0x222222))
                    .border_1()
                    .overflow_hidden()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _event: &MouseDownEvent, _window, cx| {
                            this.dragging = true;
                            cx.notify();
                        }),
                    )
                    .debug_selector(|| "branch-card".into())
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .child("short")
                            .child("badge"),
                    )
                    .child(div().child("full card title"))
            };
            let surface = div().relative().size_full();
            let surface = if self.dragging {
                surface.child(
                    card(cx)
                        .absolute()
                        .left(left)
                        .top(top)
                        .w(px(240.))
                        .h(px(90.)),
                )
            } else {
                surface.child(
                    HoverCard::new("branch-hover-card")
                        .appearance(false)
                        .open_delay(std::time::Duration::ZERO)
                        .anchor(Anchor::BottomCenter)
                        .trigger_style(
                            StyleRefinement::default()
                                .absolute()
                                .left(left)
                                .top(top)
                                .w(px(240.))
                                .h(px(90.)),
                        )
                        .trigger(card(cx))
                        .content(move |_, _, _| {
                            div()
                                .w(px(160.))
                                .h(px(60.))
                                .debug_selector(|| "branch-popover".into())
                        }),
                )
            };
            surface
                .on_mouse_move(cx.listener(
                    |this, event: &MouseMoveEvent, _window, cx| {
                        if this.dragging {
                            this.left = f32::from(event.position.x) - 120.;
                            this.top = f32::from(event.position.y) - 45.;
                            cx.notify();
                        }
                    },
                ))
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener(|this, _event: &MouseUpEvent, _window, cx| {
                        this.dragging = false;
                        cx.notify();
                    }),
                )
        }
    }

    #[gpui::test]
    fn card_height_stays_at_the_pinned_geometry_across_hover_click_and_drags(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(|cx| {
            gpui::init(cx);
            gpui::component::init(cx);
            crate::theme::install(cx);
        });
        let (_, mut view) = cx.add_window_view(|_, _| CardBranchHarness {
            dragging: false,
            left: 180.,
            top: 140.,
        });
        fn paint(view: &mut gpui::VisualTestContext) {
            for _ in 0..3 {
                view.update(|window, cx| {
                    window.draw(cx).clear(cx);
                });
            }
        }
        fn card_bounds(view: &mut gpui::VisualTestContext) -> (f32, f32, f32, f32) {
            let b = view
                .debug_bounds("branch-card")
                .expect("the harness card must be laid out");
            (
                f32::from(b.origin.x),
                f32::from(b.origin.y),
                f32::from(b.size.width),
                f32::from(b.size.height),
            )
        }
        fn centre(view: &mut gpui::VisualTestContext) -> gpui::Point<gpui::Pixels> {
            let (x, y, w, h) = card_bounds(view);
            point(px(x + w * 0.5), px(y + h * 0.5))
        }

        let mut phases: Vec<(&str, f32, f32, f32)> = Vec::new();
        paint(&mut view);
        let idle = card_bounds(&mut view);
        phases.push(("idle (HoverCard)", idle.2, idle.3, 90.));

        let hover_at = centre(&mut view);
        view.simulate_mouse_move(hover_at, None, Default::default());
        view.run_until_parked();
        paint(&mut view);
        assert!(
            view.debug_bounds("branch-popover").is_some(),
            "premise: hovering the harness card must open its popover"
        );
        let hovered = card_bounds(&mut view);
        phases.push(("hover popover open", hovered.2, hovered.3, 90.));

        for cycle in 1..=3 {
            let at = centre(&mut view);
            view.simulate_mouse_down(at, MouseButton::Left, Default::default());
            paint(&mut view);
            let pressed = card_bounds(&mut view);
            phases.push((if cycle == 1 { "pressed (click-select)" } else { "re-pressed" }, pressed.2, pressed.3, 90.));
            let moved = point(px(f32::from(at.x) + 30.), px(f32::from(at.y) + 20.));
            view.simulate_mouse_move(moved, Some(MouseButton::Left), Default::default());
            paint(&mut view);
            let dragged = card_bounds(&mut view);
            phases.push(("mid-drag", dragged.2, dragged.3, 90.));
            view.simulate_mouse_up(moved, MouseButton::Left, Default::default());
            paint(&mut view);
            let released = card_bounds(&mut view);
            phases.push(("released", released.2, released.3, 90.));
        }

        let report = phases
            .iter()
            .map(|(label, w, h, want)| format!("{label}: {w:.1}x{h:.1} (want h={want})"))
            .collect::<Vec<_>>()
            .join("; ");
        for (label, _w, h, want) in &phases {
            assert!(
                (h - want).abs() <= 1.,
                "card height must stay pinned at {want}px in phase {label:?}: {report}"
            );
        }
        // No accumulation: release heights across repeated drags must be identical.
        let releases: Vec<f32> = phases
            .iter()
            .filter(|(label, _, _, _)| *label == "released")
            .map(|(_, _, h, _)| *h)
            .collect();
        assert!(
            releases.windows(2).all(|pair| (pair[0] - pair[1]).abs() <= 1.),
            "repeated drags must not accumulate height: {report}"
        );
    }

    /// Real `AppView` painted-bounds probe. The plain card div carries no
    /// accessibility/debug registration, so `elements()`/`debug_bounds` cannot see it
    /// (verified: the painted tree exposes only the a11y-registered chrome). Its laid-out
    /// hitbox is therefore measured behaviourally: at the card's centre-x, binary-search
    /// the lowest y whose left-press still hits the card (selects it and starts a card
    /// drag), repainting between probes so each press tests the branch under measure.
    /// That bottom edge is the rendered card bottom. It must sit at the layout rect's
    /// bottom (`rect.h * zoom`, tolerance for the 1-2px border) in every phase: idle,
    /// hover popover open, click-selected, mid-drag, after drag release, and across
    /// repeated drags without accumulation. Zoom is pinned to 1.
    #[gpui::test]
    fn real_card_rendered_height_matches_layout_across_hover_click_and_drags(
        cx: &mut gpui::TestAppContext,
    ) {
        fn paint(visual: &mut gpui::VisualTestContext) {
            for _ in 0..3 {
                visual.update(|window, app| {
                    window.draw(app).clear(app);
                });
            }
        }
        fn geo(
            visual: &mut gpui::VisualTestContext,
            view: &gpui::Entity<AppView>,
            a: &str,
        ) -> (f32, f32, f32) {
            // (centre x, top y, layout height px) in window coordinates.
            visual.update(|_, app| {
                view.read_with(app, |view: &AppView, _| {
                    let pane = view.graph_pane_bounds.expect("pane bounds measured");
                    let card = view
                        .layout
                        .as_ref()
                        .and_then(|layout| layout.cards.iter().find(|card| card.id == a))
                        .expect("card a laid out");
                    let rect = screen_rect(&card.rect, &view.viewport);
                    (
                        f32::from(pane.origin.x) + rect.x + rect.w * 0.5,
                        f32::from(pane.origin.y) + rect.y,
                        rect.h,
                    )
                })
            })
        }
        fn press_hits_card(
            visual: &mut gpui::VisualTestContext,
            view: &gpui::Entity<AppView>,
            a: &str,
            at: gpui::Point<gpui::Pixels>,
        ) -> bool {
            visual.simulate_mouse_down(at, MouseButton::Left, Default::default());
            let hit = visual.update(|_, app| {
                view.read_with(app, |view: &AppView, _| {
                    view.card_drag.as_ref().is_some_and(|drag| drag.id == a)
                })
            });
            visual.simulate_mouse_up(at, MouseButton::Left, Default::default());
            paint(visual);
            hit
        }
        fn rendered_height(
            visual: &mut gpui::VisualTestContext,
            view: &gpui::Entity<AppView>,
            a: &str,
            reprepare: &dyn Fn(&mut gpui::VisualTestContext, f32, f32),
        ) -> (f32, f32) {
            let (cx_x, top_y, layout_h) = geo(visual, view, a);
            let mut lo = top_y; // hits (premise-checked by callers at top+10)
            let mut hi = top_y + layout_h + 30.; // misses
            for _ in 0..12 {
                let mid = (lo + hi) * 0.5;
                reprepare(visual, cx_x, top_y);
                if press_hits_card(visual, view, a, point(px(cx_x), px(mid))) {
                    lo = mid;
                } else {
                    hi = mid;
                }
            }
            (lo - top_y, layout_h)
        }

        let (root, view, visual) = stage4_two_card_store(cx);
        let a = "z".repeat(32);
        paint(visual);
        visual.update(|_, app| {
            view.update(app, |view, cx| {
                view.viewport.zoom = 1.;
                view.viewport.pan = (40., 10.);
                view.fit_pending = false;
                cx.notify();
            });
        });
        paint(visual);
        // Premise: a press 10px below the layout top hits the card.
        let (cx_x, top_y, layout_h) = geo(visual, &view, &a);
        assert!(
            press_hits_card(visual, &view, &a, point(px(cx_x), px(top_y + 10.))),
            "premise: pressing near the card top must select/start its drag"
        );
        assert!(
            (layout_h - 64.).abs() <= 0.01,
            "premise: decision card layout height at zoom 1 is 64px, got {layout_h}"
        );

        let idle_reprepare = |visual: &mut gpui::VisualTestContext, _x: f32, _top: f32| {
            paint(visual);
        };
        let hover_reprepare = |visual: &mut gpui::VisualTestContext, x: f32, top: f32| {
            visual.simulate_mouse_move(point(px(x), px(top + 10.)), None, Default::default());
            visual.executor().advance_clock(std::time::Duration::from_secs(2));
            visual.run_until_parked();
            paint(visual);
        };
        let drag_reprepare = |visual: &mut gpui::VisualTestContext, x: f32, top: f32| {
            visual.simulate_mouse_down(
                point(px(x), px(top + 10.)),
                MouseButton::Left,
                Default::default(),
            );
            paint(visual);
        };

        let mut phases: Vec<(String, f32, f32)> = Vec::new();
        let (h, want) = rendered_height(visual, &view, &a, &idle_reprepare);
        phases.push(("idle".into(), h, want));
        let (h, want) = rendered_height(visual, &view, &a, &hover_reprepare);
        phases.push(("hover popover open".into(), h, want));

        // Click-select (press + release at the centre), then measure idle again.
        let (cx_x, top_y, _) = geo(visual, &view, &a);
        let centre_pt = point(px(cx_x), px(top_y + 10.));
        visual.simulate_mouse_down(centre_pt, MouseButton::Left, Default::default());
        visual.simulate_mouse_up(centre_pt, MouseButton::Left, Default::default());
        paint(visual);
        let selected = visual.update(|_, app| {
            view.read_with(app, |view: &AppView, _| view.selected.clone())
        });
        assert_eq!(
            selected.as_deref(),
            Some(a.as_str()),
            "premise: clicking the card centre must select it"
        );
        let (h, want) = rendered_height(visual, &view, &a, &idle_reprepare);
        phases.push(("after click-select".into(), h, want));

        let mut release_heights: Vec<f32> = Vec::new();
        for cycle in 1..=3 {
            let (cx_x, top_y, _) = geo(visual, &view, &a);
            let start = point(px(cx_x), px(top_y + 10.));
            visual.simulate_mouse_down(start, MouseButton::Left, Default::default());
            let m1 = point(px(f32::from(start.x) + 12.), px(f32::from(start.y) + 8.));
            visual.simulate_mouse_move(m1, Some(MouseButton::Left), Default::default());
            paint(visual);
            if cycle == 1 {
                let (h, want) = rendered_height(visual, &view, &a, &drag_reprepare);
                phases.push(("mid-drag".into(), h, want));
                // rendered_height probes end with mouse-up; re-press to finish the drag.
                let (cx_x, top_y, _) = geo(visual, &view, &a);
                let start = point(px(cx_x), px(top_y + 10.));
                visual.simulate_mouse_down(start, MouseButton::Left, Default::default());
                let m2 = point(px(f32::from(start.x) + 12.), px(f32::from(start.y) + 8.));
                visual.simulate_mouse_move(m2, Some(MouseButton::Left), Default::default());
                paint(visual);
                visual.simulate_mouse_up(m2, MouseButton::Left, Default::default());
            } else {
                visual.simulate_mouse_up(m1, MouseButton::Left, Default::default());
            }
            paint(visual);
            let (h, want) = rendered_height(visual, &view, &a, &idle_reprepare);
            release_heights.push(h);
            phases.push((format!("after drag {cycle} release"), h, want));
        }

        let report = phases
            .iter()
            .map(|(label, h, want)| format!("{label}: rendered {h:.2}px vs layout {want:.2}px"))
            .collect::<Vec<_>>()
            .join("; ");
        for (label, h, want) in &phases {
            assert!(
                (h - want).abs() <= 3.,
                "real card rendered height must match layout height in phase {label:?}: {report}"
            );
        }
        assert!(
            release_heights
                .windows(2)
                .all(|pair| (pair[0] - pair[1]).abs() <= 1.),
            "repeated drags must not accumulate card height: {report}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// The wrapper must not eat the card's pointer. Drive a real `AppView` window with
    /// one graph card and press the centre of its laid-out rect: selection and the drag
    /// both start from the card element, even though the HoverCard owns the wrapper.
    #[gpui::test]
    fn stage3_real_card_keeps_press_and_drag_through_the_hover_wrapper(
        cx: &mut gpui::TestAppContext,
    ) {
        use std::cell::RefCell;
        use std::rc::Rc;

        cx.update(|cx| {
            gpui::init(cx);
            gpui::component::init(cx);
            crate::theme::install(cx);
        });
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |duration| duration.as_nanos());
        let root = std::env::temp_dir()
            .join(format!("deccy-stage3-card-{}-{unique}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join(".deccy/nodes")).expect("nodes dir");
        std::fs::create_dir_all(root.join(".deccy/rationale")).expect("rationale dir");
        let id = "z".repeat(32);
        let node = format!(
            "{{\n  \"claims\": {{}},\n  \"id\": \"{id}\",\n  \"kind\": \"decision\",\n  \"rationale\": \"rationale/a.md\",\n  \"title\": \"stage3 card\",\n  \"type\": \"text\"\n}}\n"
        );
        std::fs::write(root.join(".deccy/nodes").join(format!("{id}.json")), node)
            .expect("node fixture");
        std::fs::write(root.join(".deccy/rationale/a.md"), "why\n").expect("rationale fixture");
        // Free card dragging is flow-mode only (Stage B): pin this legacy
        // drag-through-the-hover-wrapper probe to flow via the on-disk setting.
        std::fs::write(
            root.join(".deccy/settings.json"),
            "{\"groupByType\":false}\n",
        )
        .expect("settings fixture");

        let captured: Rc<RefCell<Option<gpui::Entity<AppView>>>> = Rc::new(RefCell::new(None));
        let capture = captured.clone();
        let store = root.clone();
        let (_, visual) = cx.add_window_view(|window, app| {
            let view = app.new(|cx| AppView::new(store, None, window, cx));
            *capture.borrow_mut() = Some(view.clone());
            gpui::component::Root::new(view, window, app)
        });
        visual.update(|window, app| {
            window.draw(app).clear(app);
            window.draw(app).clear(app);
        });
        visual.run_until_parked();
        visual.update(|window, app| {
            window.draw(app).clear(app);
        });

        let view = captured.borrow().clone().expect("captured AppView");
        let loaded = visual.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                (view.model.is_some(), view.layout.as_ref().map(|l| l.cards.len()))
            })
        });
        assert_eq!(loaded, (true, Some(1)), "fixture must load one card");
        let press_at = visual.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                let card = view
                    .layout
                    .as_ref()
                    .and_then(|layout| layout.cards.iter().find(|card| !card.ghost))
                    .expect("one real card");
                let rect = screen_rect(&card.rect, &view.viewport);
                point(px(rect.x + rect.w * 0.5), px(rect.y + rect.h * 0.5))
            })
        });
        visual.simulate_mouse_down(press_at, MouseButton::Left, Default::default());
        let moved = point(px(f32::from(press_at.x) + 40.), px(f32::from(press_at.y) + 25.));
        visual.simulate_mouse_move(moved, Some(MouseButton::Left), Default::default());
        visual.simulate_mouse_up(moved, MouseButton::Left, Default::default());
        let after = visual.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                (
                    view.selected.clone(),
                    view.card_drag.as_ref().map(|drag| drag.id.clone()),
                    view.positions.contains_key(&id),
                )
            })
        });
        assert_eq!(
            after.0.as_deref(),
            Some(id.as_str()),
            "pressing the card centre must still select it through the HoverCard wrapper"
        );
        assert_eq!(
            after.1.as_deref(),
            None,
            "mouse-up must finish the card drag"
        );
        assert!(after.2, "dragging the card must record a manual position");
        let _ = std::fs::remove_dir_all(&root);
    }

    // Stage 4 gates parse production source by matching delimiters rather than line
    // numbers or fixed byte windows, so reformatting the renderer does not break them.
    fn stage4_call_source<'a>(source: &'a str, marker: &str) -> &'a str {
        let at = source
            .find(marker)
            .unwrap_or_else(|| panic!("missing call {marker:?}"));
        assert!(marker.ends_with('('), "call marker must end in '(': {marker:?}");
        let open = at + marker.len() - 1;
        let mut depth = 0i32;
        let mut in_string = false;
        let mut escaped = false;
        for (offset, ch) in source[open..].char_indices() {
            if in_string {
                if escaped {
                    escaped = false;
                } else if ch == '\\' {
                    escaped = true;
                } else if ch == '"' {
                    in_string = false;
                }
                continue;
            }
            match ch {
                '"' => in_string = true,
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth == 0 {
                        return &source[at..open + offset + 1];
                    }
                }
                _ => {}
            }
        }
        panic!("unbalanced call {marker:?}");
    }

    fn stage4_brace_block<'a>(source: &'a str, marker: &str) -> &'a str {
        let start = source
            .find(marker)
            .unwrap_or_else(|| panic!("missing block {marker:?}"));
        let open = start
            + source[start..]
                .find('{')
                .unwrap_or_else(|| panic!("no block for {marker:?}"));
        let mut depth = 0i32;
        let mut in_string = false;
        let mut escaped = false;
        for (offset, ch) in source[open..].char_indices() {
            if in_string {
                if escaped {
                    escaped = false;
                } else if ch == '\\' {
                    escaped = true;
                } else if ch == '"' {
                    in_string = false;
                }
                continue;
            }
            match ch {
                '"' => in_string = true,
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        return &source[open..open + offset + 1];
                    }
                }
                _ => {}
            }
        }
        panic!("unbalanced block for {marker:?}");
    }

    fn stage4_card_menu<'a>(real: &'a str) -> &'a str {
        let at = real.find(".context_menu(").unwrap_or_else(|| {
            panic!("real cards must attach a ContextMenuExt::context_menu: {real:?}")
        });
        stage4_call_source(&real[at..], ".context_menu(")
    }

    fn stage4_items<'a>(menu: &'a str) -> Vec<&'a str> {
        let mut items = Vec::new();
        let mut rest = menu;
        while let Some(at) = rest.find(".item(") {
            let call = stage4_call_source(&rest[at..], ".item(");
            items.push(call);
            rest = &rest[at + call.len()..];
        }
        items
    }

    fn stage4_label(item: &str) -> String {
        let at = item.find("PopupMenuItem::new(").unwrap_or_else(|| {
            panic!("menu items must be built with PopupMenuItem::new: {item:?}")
        });
        let call = stage4_call_source(&item[at..], "PopupMenuItem::new(");
        let first = call.find('"').unwrap_or_else(|| panic!("no label: {call:?}"));
        let rest = &call[first + 1..];
        let last = rest.find('"').unwrap_or_else(|| panic!("unterminated label: {call:?}"));
        rest[..last].to_string()
    }

    fn stage4_kind(label: &str) -> &'static str {
        let lower = label.trim().to_lowercase();
        if lower.contains("ask agent") {
            "ask agent"
        } else if lower.contains("copy id") {
            "copy id"
        } else if lower.contains("claims") && lower.contains("editor") {
            "open claims in editor"
        } else if lower.contains("rationale") {
            "open rationale in editor"
        } else if lower.contains("validate") {
            "validate store"
        } else if lower.contains("centre") || lower.contains("center") {
            "centre on card"
        } else if lower == "expand" {
            "expand"
        } else if lower == "collapse" {
            "collapse"
        } else {
            panic!("unexpected card menu label {label:?}");
        }
    }

    fn stage4_on_click<'a>(item: &'a str) -> &'a str {
        let at = item.find(".on_click(").unwrap_or_else(|| {
            panic!("every card menu item needs an on_click handler: {item:?}")
        });
        stage4_call_source(&item[at..], ".on_click(")
    }

    /// The card menu must list the planned commands in order, with a real
    /// `PopupMenuItem::separator()` between the editor actions and the store actions.
    #[test]
    fn stage4_card_menu_has_the_planned_items_in_order() {
        let pane = stage3_pane_source();
        let real = stage3_real_card_source(&pane);
        let menu = stage4_card_menu(real);
        let items = stage4_items(menu);
        assert_eq!(
            items.len(),
            9,
            "the card menu must have nine entries (ask agent, copy, two opens, separator, \
             validate, centre, expand, collapse): {menu:?}"
        );
        let kinds: Vec<&'static str> = items
            .iter()
            .map(|item| {
                if item.contains("PopupMenuItem::separator(")
                    || item.contains("PopupMenuItem::Separator")
                {
                    "<separator>"
                } else {
                    stage4_kind(&stage4_label(item))
                }
            })
            .collect();
        assert_eq!(
            kinds,
            [
                "ask agent",
                "copy id",
                "open claims in editor",
                "open rationale in editor",
                "<separator>",
                "validate store",
                "centre on card",
                "expand",
                "collapse",
            ],
            "card menu items are out of order (ask agent must be first): {menu:?}"
        );
        assert!(
            items[4].contains("separator"),
            "the fifth item must be PopupMenuItem::separator(): {:?}",
            items[4]
        );
    }

    /// Ghosts have no node to open or validate: the menu belongs to the real-card
    /// branch only, and must not be attached before the ghost `continue` split.
    #[test]
    fn stage4_only_real_cards_get_a_context_menu() {
        let pane = stage3_pane_source();
        let real = stage3_real_card_source(&pane);
        assert!(
            real.contains(".context_menu("),
            "non-ghost cards must get a context menu: {real:?}"
        );
        let element_at = pane
            .find("let mut element = div()")
            .expect("card element creation in render_pane");
        let ghost_at = pane[element_at..]
            .find("if card.ghost {")
            .map(|offset| element_at + offset)
            .expect("ghost card branch in render_pane");
        let shared = &pane[element_at..ghost_at];
        assert!(
            !shared.contains(".context_menu("),
            "the menu must not be attached before the ghost branch: {shared:?}"
        );
        let ghost = stage4_brace_block(&pane[ghost_at..], "if card.ghost {");
        assert!(
            !ghost.contains("context_menu") && !ghost.contains("PopupMenu"),
            "ghost cards must not get a context menu: {ghost:?}"
        );
    }

    /// `ContextMenuExt` derives its stable id from the element it wraps. The menu
    /// must therefore be on the card that owns the handlers, before `HoverCard`
    /// takes it as its trigger -- not on the hover wrapper itself.
    #[test]
    fn stage4_card_menu_is_on_the_interactive_card_not_the_hover_wrapper() {
        let pane = stage3_pane_source();
        let real = stage3_real_card_source(&pane);
        let menu_at = real
            .find(".context_menu(")
            .unwrap_or_else(|| panic!("real cards must get a context menu: {real:?}"));
        let hover_at = real
            .find("HoverCard::new(")
            .unwrap_or_else(|| panic!("real cards must keep their HoverCard: {real:?}"));
        assert!(
            menu_at < hover_at,
            "context_menu must wrap the card before HoverCard takes it as its trigger: {real:?}"
        );
        let down_at = real
            .find(".on_mouse_down(")
            .expect("card press handler in the real-card branch");
        assert!(
            down_at < menu_at,
            "the menu must be attached to the card element that already owns the press \n             handler: {real:?}"
        );
        let prefix = &real[..menu_at];
        let stmt_at = prefix
            .rfind("element =")
            .or_else(|| prefix.rfind("let "))
            .unwrap_or(0);
        let receiver = &real[stmt_at..menu_at];
        assert!(
            receiver.contains("element") || receiver.contains("card"),
            "context_menu must be called on the card element, not on a detached menu: {receiver:?}"
        );
        let menu = stage4_call_source(&real[menu_at..], ".context_menu(");
        let trigger_at = real[hover_at..]
            .find(".trigger(")
            .map(|offset| hover_at + offset)
            .expect("HoverCard trigger in the real-card branch");
        let wrapper = &real[hover_at..trigger_at];
        assert!(
            !wrapper.contains("context_menu"),
            "the HoverCard wrapper must not own the context menu: {wrapper:?}"
        );
        let trigger = stage4_call_source(&real[trigger_at..], ".trigger(");
        assert!(
            trigger.contains("element") || trigger.contains("card"),
            "the HoverCard must still take the (menued) card as its trigger: {trigger:?}"
        );
        assert!(
            menu.contains("PopupMenuItem::new("),
            "the attached menu must actually build PopupMenuItem entries: {menu:?}"
        );
    }

    /// Every item must call the existing `AppView` operations with the right datum:
    /// the full id, the first claim path, the resolved rationale, the validate
    /// action and the existing centred-on-card viewport behaviour.
    #[test]
    fn stage4_card_menu_handlers_call_the_real_app_view_methods() {
        let pane = stage3_pane_source();
        let real = stage3_real_card_source(&pane);
        let menu = stage4_card_menu(real);
        let items = stage4_items(menu);
        assert_eq!(items.len(), 9, "all nine card items need handlers: {menu:?}");
        let menu_at = real.find(".context_menu(").expect("card context menu");
        let capture_at = real
            .find("let card_element = element.id(")
            .expect("menu capture section");
        let prelude = &real[capture_at..menu_at];
        // Ignore line breaks: rustfmt may split field chains across lines.
        let compact: String = prelude.chars().filter(|ch| !ch.is_whitespace()).collect();
        // The data each item acts on must come from the hovered card/node, never from
        // the current selection (which the menu must not change either).
        for needle in [
            "copy_target = card.id.clone()",
            "card_id = card.id.clone()",
            "node.claims.first()",
            "view.root.join(&claim.path)",
            "node.rationale.as_deref()",
            "no_claims = claims_path.is_none()",
            "no_rationale = rationale_path.is_none()",
        ] {
            let needle: String = needle.chars().filter(|ch| !ch.is_whitespace()).collect();
            assert!(
                compact.contains(&needle),
                "the menu must capture the hovered card's data ({needle:?}): {prelude:?}"
            );
        }
        assert!(
            !compact.contains("view.selected"),
            "the menu prelude must still capture the hovered card's data, not the selection: \
             {prelude:?}"
        );

        // Ask agent is first: it may read the current selection to choose its count, but it
        // must remain clickable even without a valid agent config (the composer explains it)
        // and must open the composer rather than a deccy CLI action.
        let ask_item = items[0];
        let ask = stage4_on_click(ask_item);
        assert!(
            ask.contains("open_agent_composer("),
            "ask agent must open the composer from the card context menu: {ask:?}"
        );
        assert!(
            !ask_item.contains(".disabled("),
            "ask agent must stay clickable without a valid agent config: {ask_item:?}"
        );
        assert!(
            ask.contains("card_id") || ask.contains("copy_target") || ask.contains("card.id"),
            "ask agent must target the right-clicked card when it is not in the selection: {ask:?}"
        );
        assert!(
            menu.contains("selected_ids(")
                || menu.contains(".selection")
                || menu.contains("selection.")
                || menu.contains("is_selected("),
            "the ask-agent label/activation must read whether the clicked card is selected and \
             the selection count: {menu:?}"
        );

        // The remaining items keep targeting the hovered card, never the selection.
        for (index, label) in [
            (1, "copy id"),
            (2, "open claims in editor"),
            (3, "open rationale in editor"),
            (5, "validate store"),
            (6, "centre on card"),
            (7, "expand"),
            (8, "collapse"),
        ] {
            let click = stage4_on_click(items[index]);
            assert!(
                !click.contains("view.selected"),
                "{label} must not read the selection: {click:?}"
            );
        }

        let copy = stage4_on_click(items[1]);
        assert!(
            copy.contains("copy_id("),
            "copy id must call AppView::copy_id: {copy:?}"
        );
        assert!(
            copy.contains("copy_id(&copy_target") && !copy.contains("short"),
            "copy id must copy the clicked card's full id, not the short label or selection: {copy:?}"
        );

        let claims = stage4_on_click(items[2]);
        assert!(
            claims.contains("open_editor(claim_path") && claims.to_lowercase().contains("claim"),
            "open claims must open this node's first claim path with AppView::open_editor: {claims:?}"
        );
        assert!(
            items[2].contains(".disabled(") && items[2].contains("no_claims"),
            "open claims must be disabled when the node has no claims or the basis is a revision: {:?}",
            items[2]
        );

        let rationale = stage4_on_click(items[3]);
        assert!(
            rationale.contains("open_editor(rationale_path")
                && rationale.to_lowercase().contains("rationale"),
            "open rationale must open this node's resolved path with AppView::open_editor: {rationale:?}"
        );
        assert!(
            items[3].contains(".disabled(") && items[3].contains("no_rationale"),
            "open rationale must be disabled when no rationale resolves or the basis is a revision: {:?}",
            items[3]
        );

        let validate = stage4_on_click(items[5]);
        assert!(
            (validate.contains("start_actions(") || validate.contains("Intent::Validate"))
                && validate.contains("Validate"),
            "validate must go through the existing AppView action path: {validate:?}"
        );

        let centre = stage4_on_click(items[6]);
        let lower = centre.to_lowercase();
        assert!(
            lower.contains("centred_on")
                || lower.contains("centre_on")
                || centre.contains("Intent::Enter"),
            "centre on card must reuse the existing centring behaviour: {centre:?}"
        );
        assert!(
            centre.contains("centre_on(&card_id"),
            "centre on card must call AppView::centre_on with this card's id: {centre:?}"
        );

        // Expand/collapse act on the hovered card through toggle_expansion (which
        // itself guards diff mode and non-expandable ids), never the selection.
        let expand_click = stage4_on_click(items[7]);
        assert!(
            expand_click.contains("toggle_expansion(&expand_id"),
            "expand must call AppView::toggle_expansion for the hovered card: {expand_click:?}"
        );
        let collapse_click = stage4_on_click(items[8]);
        assert!(
            collapse_click.contains("toggle_expansion(&collapse_id"),
            "collapse must call AppView::toggle_expansion for the hovered card: {collapse_click:?}"
        );

        let lower_menu = menu.to_lowercase();
        let guarded = |word: &str| {
            lower_menu.contains(word)
                && (lower_menu.contains("disabled(")
                    || lower_menu.contains("is_empty(")
                    || lower_menu.contains("when(")
                    || lower_menu.contains("if "))
        };
        assert!(
            guarded("claims"),
            "open claims must be disabled or omitted when the node has no claims: {menu:?}"
        );
        assert!(
            guarded("rationale"),
            "open rationale must be disabled or omitted when no rationale resolves: {menu:?}"
        );
    }

    /// Right-click is owned by `ContextMenuExt`, while the card's own drag start is
    /// a left-button handler. Nothing in the menu builder may select a card or set
    /// drag state.
    #[test]
    fn stage4_right_click_never_starts_a_drag_or_changes_selection() {
        let pane = stage3_pane_source();
        let real = stage3_real_card_source(&pane);
        let menu = stage4_card_menu(real);
        let down_at = real
            .find(".on_mouse_down(")
            .expect("card press handler in the real-card branch");
        let press = stage4_call_source(&real[down_at..], ".on_mouse_down(");
        assert!(
            press.contains("MouseButton::Left"),
            "the card drag must start on a left-button press: {press:?}"
        );
        assert!(
            press.contains("card_drag = Some("),
            "the left-button press must still start the card drag: {press:?}"
        );
        assert!(
            !real.contains(".on_mouse_down(MouseButton::Right"),
            "the card must not add a right-button drag/select handler: {real:?}"
        );
        assert!(
            !real.contains(".on_mouse_down(MouseButton::Middle"),
            "the card must not add an inert middle-button handler to satisfy a source gate: {real:?}"
        );
        assert!(
            !menu.contains("card_drag"),
            "building or clicking the context menu must not start a drag: {menu:?}"
        );
        // Right-clicking itself must not mutate the selection; only activating the ask-agent
        // item may select the clicked card, and that selection lives in its on_click handler.
        let ask_at = menu.find("ask agent").expect("ask-agent item");
        let before_ask = &menu[..ask_at];
        assert!(
            !before_ask.contains("view.select") && !before_ask.contains("select_toggle("),
            "building the context menu must not change the selection: {before_ask:?}"
        );
    }

    /// Flow-mode wrapper: the long-standing two-card tests below were written
    /// against free card dragging, which Stage B keeps only in flow mode, so
    /// the fixture store carries `{"groupByType":false}` on disk.
    fn stage4_two_card_store<'a>(
        cx: &'a mut gpui::TestAppContext,
    ) -> (
        std::path::PathBuf,
        gpui::Entity<AppView>,
        &'a mut gpui::VisualTestContext,
    ) {
        stage4_two_card_store_grouped(cx, false)
    }

    /// A two-card store for headless menu tests: `a` has a claim and a rationale,
    /// `b` has neither, so handlers that read the selection are distinguishable
    /// from handlers that capture the hovered card. `grouped` picks the on-disk
    /// `groupByType` setting the mounted `AppView` loads at startup.
    fn stage4_two_card_store_grouped<'a>(
        cx: &'a mut gpui::TestAppContext,
        grouped: bool,
    ) -> (
        std::path::PathBuf,
        gpui::Entity<AppView>,
        &'a mut gpui::VisualTestContext,
    ) {
        use std::cell::RefCell;
        use std::rc::Rc;

        cx.update(|cx| {
            gpui::init(cx);
            gpui::component::init(cx);
            crate::theme::install(cx);
        });
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |duration| duration.as_nanos());
        let root = std::env::temp_dir().join(format!(
            "deccy-stage4-card-{}-{unique}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join(".deccy/nodes")).expect("nodes dir");
        std::fs::create_dir_all(root.join(".deccy/rationale")).expect("rationale dir");
        let a = "z".repeat(32);
        let b = "y".repeat(32);
        let digest = deccy::canonical::blob_digest(b"claim\n");
        std::fs::write(root.join("claim.md"), b"claim\n").expect("claim fixture");
        std::fs::write(root.join(".deccy/rationale/a.md"), b"why\n").expect("rationale fixture");
        std::fs::write(
            root.join(".deccy/nodes").join(format!("{a}.json")),
            format!(
                "{{\n  \"claims\": {{\"claim.md\": \"{digest}\"}},\n  \"id\": \"{a}\",\n  \"kind\": \"decision\",\n  \"rationale\": \"rationale/a.md\",\n  \"title\": \"stage4 card a\",\n  \"type\": \"text\"\n}}\n"
            ),
        )
        .expect("node a fixture");
        std::fs::write(
            root.join(".deccy/nodes").join(format!("{b}.json")),
            format!(
                "{{\n  \"claims\": {{}},\n  \"id\": \"{b}\",\n  \"kind\": \"decision\",\n  \"rationale\": null,\n  \"title\": \"stage4 card b\",\n  \"type\": \"text\"\n}}\n"
            ),
        )
        .expect("node b fixture");
        std::fs::write(
            root.join(".deccy/settings.json"),
            format!("{{\"groupByType\":{grouped}}}\n"),
        )
        .expect("settings fixture");

        let captured: Rc<RefCell<Option<gpui::Entity<AppView>>>> = Rc::new(RefCell::new(None));
        let capture = captured.clone();
        let store = root.clone();
        let (_, visual) = cx.add_window_view(|window, app| {
            let view = app.new(|cx| AppView::new(store, None, window, cx));
            *capture.borrow_mut() = Some(view.clone());
            gpui::component::Root::new(view, window, app)
        });
        visual.update(|window, app| {
            window.draw(app).clear(app);
            window.draw(app).clear(app);
        });
        visual.run_until_parked();
        visual.update(|window, app| {
            window.draw(app).clear(app);
        });
        let view = captured.borrow().clone().expect("captured AppView");
        (root, view, visual)
    }

    fn stage4_card_centre(
        visual: &mut gpui::VisualTestContext,
        view: &gpui::Entity<AppView>,
        id: &str,
    ) -> gpui::Point<gpui::Pixels> {
        visual.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                let card = view
                    .layout
                    .as_ref()
                    .and_then(|layout| layout.cards.iter().find(|card| card.id == id))
                    .unwrap_or_else(|| panic!("card {id:?} not laid out"));
                let rect = screen_rect(&card.rect, &view.viewport);
                point(px(rect.x + rect.w * 0.5), px(rect.y + rect.h * 0.5))
            })
        })
    }

    /// Right-click, let the deferred menu build and draw, then activate an item by
    /// keyboard (`down` from the first item, so N downs selects item N+1).
    fn stage4_open_menu_item(
        visual: &mut gpui::VisualTestContext,
        at: gpui::Point<gpui::Pixels>,
        keys: &str,
    ) {
        visual.simulate_mouse_down(at, MouseButton::Right, Default::default());
        visual.simulate_mouse_up(at, MouseButton::Right, Default::default());
        visual.run_until_parked();
        visual.update(|window, app| {
            window.draw(app).clear(app);
            window.draw(app).clear(app);
        });
        visual.simulate_keystrokes(keys);
        visual.run_until_parked();
    }

    /// Real end-to-end gate for the thing source assertions cannot prove: a right press
    /// inside the HoverCard-wrapped card reaches the card's context menu, leaves selection,
    /// drag, pan and search untouched, and the menu acts on the pressed card rather than
    /// on the previously selected one.
    #[gpui::test]
    fn stage4_right_click_opens_the_card_menu_and_uses_the_clicked_card(
        cx: &mut gpui::TestAppContext,
    ) {
        let (root, view, visual) = stage4_two_card_store(cx);
        let a = "z".repeat(32);
        let b = "y".repeat(32);
        let loaded = visual.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                (
                    view.model.is_some(),
                    view.layout.as_ref().map(|layout| layout.cards.len()),
                )
            })
        });
        assert_eq!(loaded, (true, Some(2)), "fixture must load both cards");
        visual.update(|_, app| {
            view.update(app, |view, cx| {
                view.select(b.clone(), cx);
                view.search.active = true;
            });
        });
        visual.update(|window, app| window.draw(app).clear(app));
        visual.run_until_parked();

        let at = stage4_card_centre(visual, &view, &a);
        let before = visual.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                (
                    view.selected.clone(),
                    view.card_drag.is_some(),
                    view.positions.len(),
                    view.viewport.pan,
                    view.search.active,
                )
            })
        });
        let focus_before = visual.update(|window, app| format!("{:?}", window.focused(app)));
        // A right-drag must neither select nor move the card.
        let dragged = point(px(f32::from(at.x) + 30.), px(f32::from(at.y) + 20.));
        visual.simulate_mouse_down(at, MouseButton::Right, Default::default());
        visual.simulate_mouse_move(dragged, Some(MouseButton::Right), Default::default());
        visual.simulate_mouse_up(dragged, MouseButton::Right, Default::default());
        visual.run_until_parked();
        visual.update(|window, app| {
            window.draw(app).clear(app);
            window.draw(app).clear(app);
        });
        let after = visual.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                (
                    view.selected.clone(),
                    view.card_drag.is_some(),
                    view.positions.len(),
                    view.viewport.pan,
                    view.search.active,
                )
            })
        });
        assert_eq!(after, before, "a right press must not select, drag, pan or exit search");
        let focus_after = visual.update(|window, app| format!("{:?}", window.focused(app)));
        assert_ne!(
            focus_after, focus_before,
            "right-clicking the card must open the context menu (which takes focus)"
        );

        // The first item is `copy id`; activating it must copy the pressed card's id
        // even though card b is selected. Return the pointer to the trigger first so
        // menu item hover state matches the keyboard navigation.
        visual.simulate_mouse_move(at, None, Default::default());
        visual.run_until_parked();
        visual.update(|window, app| window.draw(app).clear(app));
        visual.simulate_keystrokes("down down enter");
        visual.run_until_parked();
        let clipboard = visual.update(|_, app| {
            app.read_from_clipboard()
                .and_then(|item| item.text().map(|text| text.to_string()))
        });
        assert_eq!(
            clipboard.as_deref(),
            Some(a.as_str()),
            "copy id must copy the right-clicked card, not the selection ({b})"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// The remaining card items must use the hovered node, not the selection:
    /// centring targets card a's rect, the editor items open a's resolved claim and
    /// rationale, and the same items are inert on a card that has neither.
    #[gpui::test]
    fn stage4_card_menu_items_use_the_hovered_node(cx: &mut gpui::TestAppContext) {
        let (root, view, visual) = stage4_two_card_store(cx);
        let a = "z".repeat(32);
        let b = "y".repeat(32);
        visual.update(|_, app| {
            view.update(app, |view, cx| view.select(b.clone(), cx));
        });
        visual.update(|window, app| window.draw(app).clear(app));
        visual.run_until_parked();

        let at = stage4_card_centre(visual, &view, &a);
        let expected_pan = visual.update(|window, app| {
            view.read_with(app, |view: &AppView, app| {
                let rect = view
                    .layout
                    .as_ref()
                    .and_then(|layout| layout.cards.iter().find(|card| card.id == a))
                    .map(|card| card.rect)
                    .expect("card a rect");
                let (width, height) = view.pane_size(window, app);
                view.viewport.centred_on(&rect, (width, height)).pan
            })
        });
        // Item 7 (focusable 6): centre on card.
        stage4_open_menu_item(visual, at, "down down down down down down enter");
        let centred = visual.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                (view.viewport.pan, view.selected.clone())
            })
        });
        close_point(
            centred.0,
            expected_pan,
            1.,
            "centre on card must target the right-clicked card's rect"
        );
        assert_eq!(
            centred.1.as_deref(),
            Some(b.as_str()),
            "centring from the menu must not change the selection"
        );

        // Item 3 (focusable 3): open claims in editor.
        let at = stage4_card_centre(visual, &view, &a);
        stage4_open_menu_item(visual, at, "down down down enter");
        let opened = visual.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                view.editor.as_ref().map(|session| session.path().to_path_buf())
            })
        });
        assert_eq!(
            opened.as_deref(),
            Some(root.join("claim.md").as_path()),
            "open claims must open the hovered node's resolved claim path"
        );
        visual.update(|_, app| {
            view.update(app, |view, cx| {
                view.editor = None;
                view.editor_sub = None;
                cx.notify();
            });
        });
        visual.update(|window, app| window.draw(app).clear(app));

        // Item 4 (focusable 4): open rationale in editor.
        let at = stage4_card_centre(visual, &view, &a);
        stage4_open_menu_item(visual, at, "down down down down enter");
        let opened = visual.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                view.editor.as_ref().map(|session| session.path().to_path_buf())
            })
        });
        assert_eq!(
            opened.as_deref(),
            Some(root.join(".deccy/rationale/a.md").as_path()),
            "open rationale must open the hovered node's resolved rationale"
        );
        visual.update(|_, app| {
            view.update(app, |view, cx| {
                view.editor = None;
                view.editor_sub = None;
                view.search.active = false;
                cx.notify();
            });
        });
        visual.update(|window, app| window.draw(app).clear(app));

        // Card b has no claims or rationale: those two items must be disabled.
        let at = stage4_card_centre(visual, &view, &b);
        stage4_open_menu_item(visual, at, "down down down enter");
        let opened = visual.update(|_, app| {
            view.read_with(app, |view: &AppView, _| view.editor.is_some())
        });
        assert!(!opened, "a card without claims must not open an editor");
        let at = stage4_card_centre(visual, &view, &b);
        stage4_open_menu_item(visual, at, "down down down down enter");
        let opened = visual.update(|_, app| {
            view.read_with(app, |view: &AppView, _| view.editor.is_some())
        });
        assert!(!opened, "a card without a rationale must not open an editor");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Under a revision basis only the structural `validate store` command on a card
    /// must be disabled. RED (user report): the editor items stay enabled (disabled
    /// only when the card has no claims / rationale at all), as do `copy id` and
    /// `centre on card`.
    #[test]
    fn revision_basis_disables_only_validate_on_the_card_menu() {
        let source =
            std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/graph_pane.rs"))
                .expect("read graph_pane source");
        let cut = source
            .find("\n#[cfg(test)]\nmod tests {")
            .expect("test module marker");
        let production = &source[..cut];
        let at = production
            .find("fn render_pane(")
            .expect("render_pane function");
        let pane = &production[at..];
        let menu_at = pane
            .find(".context_menu(")
            .expect("the card context menu in render_pane");
        let menu = &pane[menu_at..];
        assert!(
            menu.contains("shows_working_tree("),
            "the card menu must still read the display basis for its structural commands: {menu:?}"
        );
        for (label, disabled) in [
            ("open claims in editor", ".disabled(no_claims"),
            ("open rationale in editor", ".disabled(no_rationale"),
        ] {
            let item_at = menu
                .find(label)
                .unwrap_or_else(|| panic!("the card menu must still name {label:?}"));
            let item = &menu[item_at..(item_at + label.len() + 160).min(menu.len())];
            assert!(
                item.contains(disabled) && !item.contains("!working_tree"),
                "{label:?} must be enabled under a revision basis (disabled only for a missing file): {item:?}"
            );
        }
        {
            let label = "validate store";
            let item_at = menu
                .find(label)
                .unwrap_or_else(|| panic!("the card menu must still name {label:?}"));
            let item = &menu[item_at..(item_at + label.len() + 160).min(menu.len())];
            assert!(
                item.contains(".disabled(!working_tree)"),
                "{label:?} must stay disabled under a revision basis: {item:?}"
            );
        }
        for label in ["copy id", "centre on card"] {
            assert!(
                menu.contains(label),
                "{label:?} must stay available under a revision basis"
            );
        }
    }

    /// RED behavioural companion (stage4 rig): under a revision basis the card menu's
    /// editor items must be enabled and open the working-tree files on disk, while
    /// `validate store` stays guarded -- no keyboard walk may start a run.
    #[gpui::test]
    fn revision_basis_card_menu_editor_items_open_working_tree_files(
        cx: &mut gpui::TestAppContext,
    ) {
        fn revision_centre(
            visual: &mut gpui::VisualTestContext,
            view: &gpui::Entity<AppView>,
            id: &str,
        ) -> gpui::Point<gpui::Pixels> {
            visual.update(|_, app| {
                view.read_with(app, |view: &AppView, _| {
                    let card = view
                        .layout
                        .as_ref()
                        .and_then(|layout| layout.cards.iter().find(|card| card.id == id))
                        .unwrap_or_else(|| panic!("card {id:?} not laid out"));
                    let (x, y) = view.viewport.screen((card.rect.x, card.rect.y));
                    // Stage C: painted bounds are in window coordinates and the
                    // graph underlay starts at the window's left edge below the
                    // toolbar -- the diff left panel is an overlay in front of
                    // it and no longer shifts the graph's origin.
                    point(
                        px(x + card.rect.w * view.viewport.zoom / 2.),
                        px(crate::theme::TOOLBAR_H + y + card.rect.h * view.viewport.zoom / 2.),
                    )
                })
            })
        }
        fn paint(visual: &mut gpui::VisualTestContext) {
            visual.update(|window, app| {
                window.draw(app).clear(app);
                window.draw(app).clear(app);
            });
        }

        let (root, view, visual) = stage4_two_card_store(cx);
        let a = "z".repeat(32);
        visual.update(|_, app| {
            view.update(app, |view, cx| {
                view.diff = Some(crate::diff_view::DiffState {
                    request: crate::diff_engine::DiffRequest {
                        from: crate::diff_engine::DiffSide::WorkingTree,
                        to: crate::diff_engine::DiffSide::Revision(
                            "revision-under-test".to_string(),
                        ),
                    },
                    result: Some(std::rc::Rc::new(crate::diff_engine::DiffResult {
                        from: crate::diff_engine::DiffSide::WorkingTree,
                        to: crate::diff_engine::DiffSide::Revision(
                            "revision-under-test".to_string(),
                        ),
                        graph: deccy::diff::diff(
                            &deccy::diff::Snapshot::new(),
                            &deccy::diff::Snapshot::new(),
                        ),
                        from_snapshot: deccy::diff::Snapshot::new(),
                        to_snapshot: deccy::diff::Snapshot::new(),
                        marks: std::collections::BTreeMap::new(),
                    })),
                    error: None,
                    running: false,
                    generation: 0,
                    overlay: true,
                    history_target: None,
                    revisions: None,
                    resolve_default: false,
                    text: Default::default(),
                });
                cx.notify();
            });
        });
        paint(visual);
        visual.run_until_parked();
        paint(visual);
        let basis = visual.update(|_, app| {
            view.read_with(app, |view: &AppView, _| view.shows_working_tree())
        });
        assert!(!basis, "fixture premise: the injected diff is a revision basis");

        let mut opened_paths = std::collections::BTreeSet::new();
        for downs in 1..=6 {
            visual.update(|_, app| {
                view.update(app, |view, cx| {
                    view.editor = None;
                    view.editor_sub = None;
                    view.runs.clear();
                    view.running = None;
                    cx.notify();
                });
            });
            paint(visual);
            let at = revision_centre(visual, &view, &a);
            stage4_open_menu_item(visual, at, &format!("{}enter", "down ".repeat(downs)));
            paint(visual);
            let state = visual.update(|_, app| {
                view.read_with(app, |view: &AppView, _| {
                    (
                        view.editor.as_ref().map(|s| s.path().to_path_buf()),
                        view.runs.len(),
                        view.running.clone(),
                    )
                })
            });
            assert!(
                state.1 == 0 && state.2.is_none(),
                "validate store must stay guarded under a revision ({downs} down): {state:?}"
            );
            if let Some(path) = &state.0 {
                assert!(
                    path == &root.join("claim.md")
                        || path == &root.join(".deccy/rationale/a.md"),
                    "a card editor item under a revision must open a working-tree file on disk ({downs} down): {state:?}"
                );
                opened_paths.insert(path.clone());
            }
            visual.simulate_keystrokes("escape");
            paint(visual);
        }
        assert!(
            opened_paths.contains(&root.join("claim.md")),
            "open claims in editor must act under a revision basis: {opened_paths:?}"
        );
        assert!(
            opened_paths.contains(&root.join(".deccy/rationale/a.md")),
            "open rationale in editor must act under a revision basis: {opened_paths:?}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn render_pane_wires_diff_dim_opacity_edge_alpha_and_changed_accent() {
        let pane = stage3_pane_source();
        for (needle, why) in [
            ("DIFF_DIM_OPACITY", "unmarked cards paint at the frozen 0.25 under the overlay"),
            ("diff_edge_alpha(", "edges scale by marked endpoints"),
            ("DIFF_EDGE_DIM_ALPHA", "neither-endpoint edge alpha"),
            ("DIFF_EDGE_ONE_MARKED_ALPHA", "one-endpoint edge alpha"),
        ] {
            assert!(pane.contains(needle), "render_pane must wire {why} ({needle:?})");
        }
        assert!(pane.contains("ring_color("), "marked cards and edges paint through ring_color");
        assert!(pane.contains("\"changed\", *theme::WARN"), "a changed mark reads in theme::WARN (amber), not ACCENT");
        let guard_at = pane.find("!selected && !search_ring").expect("selection/search guard before the WARN badge border");
        assert!(guard_at < pane.find("border_color(*theme::WARN)").expect("WARN badge border"), "selection/search ring must still win over the badge tint");
    }

    #[test]
    fn ghost_stroke_is_scaled_by_the_diff_dim_factor_under_the_overlay() {
        let pane = stage3_pane_source();
        assert!(pane.contains("DIFF_DIM_OPACITY"), "ghost stroke alpha must scale by DIFF_DIM_OPACITY under the overlay");
        assert!(pane.contains("ghost_dimmed(view)") || pane.contains("DimLevel::DiffDim"), "ghost dimming must still consult the overlay state");
    }

    // -----------------------------------------------------------------------------------
    // Stage B.1: selected-outside edges/ghosts go to diff strength, not generic half.

    /// Edge-colour pin: where the edge colour is finally assembled for
    /// `edges.push`, a selected-outside edge must be scaled by
    /// `theme::DIFF_EDGE_DIM_ALPHA` (0.15) — via that constant, a level-aware
    /// helper, or the strongest DimLevel — instead of only the generic
    /// `edge_color_flags(flags, dim)` halving. The generic bool path itself is
    /// the preserved no-selection behaviour and is pinned by the older tests.
    #[test]
    fn stage_b_selected_outside_edges_use_diff_edge_alpha_not_generic_half() {
        let pane = stage3_pane_source();
        let color_at = pane
            .find("let mut edge_color")
            .expect("edge colour assembly in render_pane");
        let push_at = pane[color_at..]
            .find("edges.push")
            .map(|offset| color_at + offset)
            .expect("edges.push after the edge colour");
        let assembly = &pane[color_at..push_at];
        assert!(
            stage_b_contains_any(
                assembly,
                &[
                    "DIFF_EDGE_DIM_ALPHA",
                    "SelectedDim",
                    "DimLevel",
                    "dim_level(",
                    "edge_color_level",
                    "edge_color_flags_at",
                    "selected_dim",
                    "strong",
                ]
            ),
            "selected-outside edges must scale by DIFF_EDGE_DIM_ALPHA (0.15), not only the generic 0.5: {assembly:?}"
        );
    }

    /// Ghost-stroke pin: at least one `DIFF_DIM_OPACITY` scaling in the canvas
    /// ghost loop must be guarded by the selected-outside cause (highlighted /
    /// selected / strongest level), not only by the diff overlay. Today the
    /// only DIFF branch is `overlay_on && ghost_dimmed(view)` and selected
    /// ghosts fall into the generic `*= 0.55` branch.
    #[test]
    fn stage_b_selected_outside_ghosts_use_diff_dim_opacity_not_generic() {
        let pane = stage3_pane_source();
        let ghosts_at = pane.find("let mut ghosts").expect("canvas ghost loop");
        let draws_at = pane[ghosts_at..]
            .find("let draws")
            .map(|offset| ghosts_at + offset)
            .expect("CanvasDraws assembly after ghosts");
        let block = &pane[ghosts_at..draws_at];
        let mut guarded = false;
        for (at, _) in block.match_indices("DIFF_DIM_OPACITY") {
            let window_start = at.saturating_sub(400);
            let window = &block[window_start..at];
            if stage_b_contains_any(
                window,
                &["highlighted", "selected", "DimLevel", "SelectedDim", "outside", "strong"],
            ) {
                guarded = true;
            }
        }
        assert!(
            guarded,
            "a ghost stroke scaled by DIFF_DIM_OPACITY (0.25) must be guarded by the selected-outside cause: {block:?}"
        );
    }

    /// Judge (Stage B): the canvas ghost stroke must use the same `dim_level` as
    /// the ghost card element. A ghost inside the selected neighbourhood is
    /// Bright (or Dim on a search miss) as a card, so the stroke's DIFF branch
    /// must not also fire on the bare `overlay_on && ghost_dimmed(view)` shortcut
    /// (`ghost_dimmed` is true whenever the overlay toggle is on). Currently
    /// FAILING: that shortcut is still a disjunct of the DIFF condition.
    #[test]
    fn stage_b_judge_ghost_canvas_diff_branch_must_not_fire_for_inside_ghosts() {
        let pane = stage3_pane_source();
        let ghosts_at = pane.find("let mut ghosts").expect("canvas ghost loop");
        let draws_at = pane[ghosts_at..]
            .find("let draws")
            .map(|offset| ghosts_at + offset)
            .expect("CanvasDraws assembly after ghosts");
        let block = &pane[ghosts_at..draws_at];
        let scale_at = block
            .find("color.a *= theme::DIFF_DIM_OPACITY")
            .expect("ghost stroke DIFF scaling");
        let if_at = block[..scale_at].rfind("if ").expect("if guarding the ghost DIFF scaling");
        let condition = &block[if_at..scale_at];
        assert!(
            condition.contains("DiffDim")
                || condition.contains("selected_outside_ghost")
                || condition.contains("dim_level("),
            "ghost DIFF branch must be keyed on dim_level: {condition:?}"
        );
        assert!(
            !condition.contains("ghost_dimmed"),
            "ghost DIFF branch must not fire on bare ghost_dimmed (true under any answered overlay, \
             including for ghosts inside the selected neighbourhood, whose card stays Bright/Dim): {condition:?}"
        );
    }

    // -----------------------------------------------------------------------------------
    // Stage B.2: zoom anchor.

    /// Pure-helper contract for `zoom_anchor(cursor, pane)`, pinned on its body:
    /// a finite cursor inside the half-open pane rect `[0,w)x[0,h)` is returned
    /// unchanged; a cursor outside any side (left/top/right/bottom, including
    /// the `x == w` / `y == h` boundary), a NaN/infinite cursor, or a
    /// degenerate/non-finite pane falls back — centre `(w/2, h/2)` for a sound
    /// pane, `(0., 0.)` for a degenerate/non-finite one.
    #[test]
    fn stage_b_zoom_anchor_inside_outside_boundary_and_nonfinite() {
        let production = stage_b_production();
        let body = stage_b_fn_body(&production, "fn zoom_anchor(");
        let compact = stage_b_compact(body);
        assert!(
            compact.contains("zoom_anchor(cursor:(f32,f32),pane:(f32,f32))->(f32,f32)"),
            "zoom_anchor signature must be (cursor, pane) -> (f32, f32): {body:?}"
        );
        assert!(
            compact.contains("is_finite"),
            "zoom_anchor must guard non-finite inputs: {body:?}"
        );
        // Inside: lower bounds on both axes, returned unchanged.
        assert!(
            stage_b_contains_any(&compact, &["cursor.0>=0.", "0.<=cursor.0"]),
            "left inside bound (cursor.0 >= 0): {body:?}"
        );
        assert!(
            stage_b_contains_any(&compact, &["cursor.1>=0.", "0.<=cursor.1"]),
            "top inside bound (cursor.1 >= 0): {body:?}"
        );
        // Inside: half-open upper bounds on both axes (x == w / y == h are OUTSIDE).
        assert!(
            stage_b_contains_any(&compact, &["cursor.0<pane.0", "pane.0>cursor.0"]),
            "right inside bound must be half-open (cursor.0 < pane.0): {body:?}"
        );
        assert!(
            stage_b_contains_any(&compact, &["cursor.1<pane.1", "pane.1>cursor.1"]),
            "bottom inside bound must be half-open (cursor.1 < pane.1): {body:?}"
        );
        assert!(
            stage_b_contains_any(&compact, &["=>cursor", "returncursor", "{cursor}", "(cursor.0,cursor.1)"]),
            "an inside cursor must be returned unchanged: {body:?}"
        );
        // Outside / unusable cursor on a sound pane: the pane centre.
        assert!(
            stage_b_contains_any(&compact, &["pane.0*0.5", "pane.0/2.", "pane.0/2"]),
            "outside fallback must centre x (pane.0 * 0.5): {body:?}"
        );
        assert!(
            stage_b_contains_any(&compact, &["pane.1*0.5", "pane.1/2.", "pane.1/2"]),
            "outside fallback must centre y (pane.1 * 0.5): {body:?}"
        );
        // Degenerate / non-finite pane: the pinned (0., 0.) fallback.
        assert!(
            stage_b_contains_any(&compact, &["pane.0<=0.", "pane.0<=0"])
                || stage_b_contains_any(&compact, &["pane.1<=0.", "pane.1<=0"]),
            "degenerate pane sizes must be rejected: {body:?}"
        );
        assert!(
            stage_b_contains_any(&compact, &["(0.,0.)", "(0.0,0.0)"]),
            "degenerate/non-finite pane must fall back to (0., 0.): {body:?}"
        );
    }

    /// Wiring pin: `on_scroll` must validate the pane-local cursor through
    /// `zoom_anchor` (using the measured `graph_pane_bounds`, falling back to
    /// `pane_size()` / the toolbar-offset math) instead of unconditionally
    /// zooming at the raw cursor. Scroll intent/factor behaviour is preserved.
    #[test]
    fn stage_b_on_scroll_zooms_at_the_validated_pane_anchor() {
        let production = stage_b_production();
        let start = production.find("fn on_scroll(").expect("AppView::on_scroll");
        let end = production[start..]
            .find("\nfn paint_canvas")
            .map(|offset| start + offset)
            .unwrap_or(production.len());
        let body = &production[start..end];
        assert!(
            body.contains("scroll_intent(") && body.contains("zoom_factor("),
            "on_scroll must keep scroll_intent/zoom_factor behaviour: {body:?}"
        );
        assert!(
            body.contains("zoom_anchor("),
            "on_scroll must compute its zoom anchor via zoom_anchor: {body:?}"
        );
        assert!(
            stage_b_contains_any(
                body,
                &["zoom_anchor(local", "zoom_anchor(cursor", "zoom_anchor(pane_local", "zoom_anchor((fx(event.position"]
            ),
            "the anchor must be computed from the pane-local cursor position: {body:?}"
        );
        assert!(
            body.contains("graph_pane_bounds"),
            "on_scroll must use the measured graph_pane_bounds when known: {body:?}"
        );
        assert!(
            body.contains("pane_size("),
            "on_scroll must fall back to pane_size() when bounds are unknown: {body:?}"
        );
        assert!(
            !body.contains("zoom_at(local"),
            "on_scroll must no longer zoom unconditionally at the raw local cursor: {body:?}"
        );
    }

    /// Wheel zoom-out uses the looser dynamic floor (`zoom_out_floor`, fit * 0.8)
    /// and stays cursor-anchored: manual zoom never snaps to the centred
    /// `Viewport::fit` viewport. Only layout changes / `fit_pending` may refit.
    #[test]
    fn on_scroll_zoom_out_uses_the_looser_floor_without_snapping() {
        let production = stage_b_production();
        let start = production.find("fn on_scroll(").expect("AppView::on_scroll");
        let end = production[start..]
            .find("\nfn paint_canvas")
            .map(|offset| start + offset)
            .unwrap_or(production.len());
        let body = &production[start..end];
        let floor_at = body.find("zoom_out_floor(").unwrap_or_else(|| {
            panic!(
                "on_scroll must compute the zoom-out floor with Viewport::zoom_out_floor: {body:?}"
            )
        });
        let zoom_at = body.find("zoom_at(").expect("on_scroll still zooms");
        assert!(
            floor_at < zoom_at,
            "the dynamic floor must be computed before the zoom step: {body:?}"
        );
        assert!(
            !body.contains("Viewport::fit(") && !body.contains("Self::fit("),
            "manual zoom must not snap to the exact fit viewport: {body:?}"
        );
        assert!(
            !body.contains("self.viewport =") && !body.contains("self.viewport="),
            "manual zoom must only call zoom_at, never replace the viewport/pan: {body:?}"
        );
        assert!(
            !body.contains("self.viewport.pan =") && !body.contains("self.viewport.zoom ="),
            "manual zoom must not replace the pan or zoom fields directly: {body:?}"
        );
        assert!(
            !body.contains("centred_on("),
            "manual zoom must not re-centre the viewport: {body:?}"
        );
        assert!(
            body.contains("graph_pane_bounds") && body.contains("pane_size("),
            "the floor must use the measured bounds and the pane-size fallback: {body:?}"
        );
        assert!(
            !body.contains("theme::MIN_ZOOM") && !body.contains("theme::MAX_ZOOM"),
            "on_scroll must not fall back to fixed zoom constants: {body:?}"
        );
    }

    /// Stage B (redraw discipline) B2: `on_scroll` must not notify when the scroll step
    /// leaves the viewport unchanged (factor 1, non-finite factor, zero pan delta). `Viewport` derives
    /// `PartialEq` (graph_pane.rs:28), so the handler captures `let before = self.viewport;`
    /// up front and notifies only under `if self.viewport != before`.
    #[test]
    fn scroll_only_notifies_when_viewport_changes() {
        let production = stage_b_production();
        let start = production.find("fn on_scroll(").expect("AppView::on_scroll");
        let end = production[start..]
            .find("\nfn paint_canvas")
            .map(|offset| start + offset)
            .unwrap_or(production.len());
        let body = &production[start..end];
        let compact = stage_b_compact(body);
        assert!(
            compact.contains("letbefore=self.viewport;"),
            "on_scroll must capture the pre-scroll viewport (`let before = self.viewport;`): {body:?}"
        );
        assert!(
            compact.contains("ifself.viewport!=before"),
            "on_scroll must compare the viewport after clamping (`if self.viewport != before`): {body:?}"
        );
        let before_at = compact.find("letbefore=self.viewport;").expect("viewport capture");
        let guard_at = compact.find("ifself.viewport!=before").expect("viewport guard");
        assert!(
            before_at < guard_at,
            "the viewport must be captured before it is mutated and compared after: {body:?}"
        );
        let first_notify = compact.find("cx.notify();").expect("on_scroll notify");
        assert!(
            first_notify > guard_at,
            "on_scroll's only notify must sit under the viewport-changed guard, not run unconditionally: {body:?}"
        );
    }

    /// Stage B B3 (canvas cache key): `CanvasCacheKey` (graph_pane.rs) must capture every
    /// input the `CanvasDraws` computation in `render_pane` reads: the layout revision
    /// (edges/ghosts geometry, flags, and — via the rebuild funnel — the model that
    /// `dim_level`/`search_matches`/`filters.matches` read), the viewport (screen-space
    /// edge/ghost coordinates and every zoom-scaled width), the selection and
    /// `hide_connectors` (the highlighted neighbourhood), the search query and the full
    /// filter set (generic dimming), and the diff overlay + result identity (marks,
    /// edge alpha, removed-edge/ghost strokes). `diff_result_ptr` is the Rc identity of
    /// the answered result: `diff_generation` alone cannot tell two results accepted
    /// under one generation apart.
    #[test]
    fn canvas_cache_key_covers_every_canvas_draws_input() {
        let production = stage_b_production();
        let key = stage4_brace_block(&production, "struct CanvasCacheKey");
        for needle in [
            "layout_rev: u64",
            "viewport: Viewport",
            "selected: Option<String>",
            "hide_connectors: bool",
            // Stage B: lane fills/headers and polyline edges are draws inputs,
            // so the grouping state must be part of the key even though
            // toggling also bumps layout_rev.
            "group_by_type: bool",
            "group_layout: GroupLayout",
            "search_query: String",
            "diff_overlay: bool",
            "diff_generation: u64",
            "diff_result_ptr: usize",
        ] {
            assert!(
                key.contains(needle),
                "CanvasCacheKey must capture {needle:?}: {key:?}"
            );
        }
        assert!(
            key.contains("filters:") && key.contains("Filters"),
            "CanvasCacheKey must carry the full filter set (`filters: Filters`), not just any_active: {key:?}"
        );
    }

    /// Stage B B3 (canvas cache reuse): `render_pane` builds a `CanvasCacheKey`, reuses
    /// the cached `Arc<CanvasDraws>` on a hit (second `canvas_draws_cache` access), and
    /// only recomputes + stores (`Arc::new(CanvasDraws { .. })`) on a miss.
    #[test]
    fn render_pane_reuses_the_cached_canvas_draws_on_a_hit() {
        let pane = stage3_pane_source();
        assert!(
            pane.contains("CanvasCacheKey"),
            "render_pane must build a CanvasCacheKey for the draws cache: {pane:?}"
        );
        let cache_uses = pane.matches("canvas_draws_cache").count();
        assert!(
            cache_uses >= 2,
            "render_pane must both read (hit) and store (miss) view.canvas_draws_cache, found {cache_uses} use(s): {pane:?}"
        );
        assert!(
            stage_b_contains_any(&pane, &["Arc::new(CanvasDraws", "Arc<CanvasDraws>"]),
            "the draws must be wrapped in an Arc for the canvas closure (`Arc::new(CanvasDraws {{ .. }})`): {pane:?}"
        );
    }

    /// Judge (Stage B): behavioural cache test. A redraw with unchanged inputs must
    /// reuse the very same `Arc<CanvasDraws>` (source pins cannot prove the hit path
    /// runs), and changing any claimed key input — selection, search query, filters,
    /// viewport, layout revision, diff overlay/generation — must recompute (new Arc)
    /// rather than paint stale draws. Arc identity is a valid oracle here: on a miss
    /// the new Arc is allocated while the cached predecessor is still alive, so its
    /// address cannot equal the predecessor's.
    #[gpui::test]
    fn judge_canvas_cache_reuses_on_hit_and_recomputes_on_key_change(
        cx: &mut gpui::TestAppContext,
    ) {
        let (root, view, mut visual) = stage4_two_card_store(cx);
        let b = "y".repeat(32);
        let draw = |visual: &mut gpui::VisualTestContext| {
            visual.update(|window, app| {
                window.draw(app).clear(app);
            });
            visual.run_until_parked();
        };
        let cached = |visual: &mut gpui::VisualTestContext,
                      view: &gpui::Entity<AppView>| {
            visual.update(|_, app| {
                view.read_with(app, |view: &AppView, _| {
                    view.canvas_draws_cache
                        .as_ref()
                        .map(|(_key, draws)| (Arc::as_ptr(draws) as usize, draws.zoom))
                        .expect("render_pane must store canvas draws in the cache")
                })
            })
        };
        draw(&mut visual);
        let (first_ptr, first_zoom) = cached(&mut visual, &view);
        assert!(first_zoom > 0., "fixture: cached draws carry the live zoom");
        draw(&mut visual);
        draw(&mut visual);
        assert_eq!(
            cached(&mut visual, &view).0,
            first_ptr,
            "an unchanged redraw must hit the cache and reuse the same Arc<CanvasDraws>"
        );

        // Selection is a key input.
        let mut previous = first_ptr;
        visual.update(|_, app| {
            view.update(app, |view, cx| view.select(b.clone(), cx));
        });
        draw(&mut visual);
        let ptr = cached(&mut visual, &view).0;
        assert_ne!(ptr, previous, "changing the selection must miss the cache");
        previous = ptr;

        // Search query is a key input.
        visual.update(|_, app| {
            view.update(app, |view, cx| {
                view.search.query = "nomatch-zzz".to_string();
                cx.notify();
            });
        });
        draw(&mut visual);
        let ptr = cached(&mut visual, &view).0;
        assert_ne!(ptr, previous, "changing the search query must miss the cache");
        previous = ptr;

        // The full filter set is a key input.
        visual.update(|_, app| {
            view.update(app, |view, cx| {
                view.filters.stale = true;
                cx.notify();
            });
        });
        draw(&mut visual);
        let ptr = cached(&mut visual, &view).0;
        assert_ne!(ptr, previous, "toggling a filter must miss the cache");
        previous = ptr;

        // Viewport (zoom) is a key input, and the recomputed draws carry the new zoom
        // (proving the miss branch really recomputed from live state, not a stale hit).
        visual.update(|_, app| {
            view.update(app, |view, cx| {
                view.viewport.zoom = 1.7;
                cx.notify();
            });
        });
        draw(&mut visual);
        let (ptr, zoom) = cached(&mut visual, &view);
        assert_ne!(ptr, previous, "changing the viewport zoom must miss the cache");
        assert!(
            (zoom - 1.7).abs() < 1e-6,
            "recomputed draws must reflect the new zoom, got {zoom}"
        );
        previous = ptr;

        // The layout funnel: rebuild_layout bumps layout_rev, which is a key input.
        visual.update(|_, app| {
            view.update(app, |view, cx| {
                view.rebuild_layout();
                cx.notify();
            });
        });
        draw(&mut visual);
        let ptr = cached(&mut visual, &view).0;
        assert_ne!(ptr, previous, "rebuild_layout (layout_rev bump) must miss the cache");
        previous = ptr;

        // Diff overlay switch and generation are key inputs.
        visual.update(|_, app| {
            view.update(app, |view, cx| {
                view.diff = Some(crate::diff_view::DiffState {
                    request: crate::diff_engine::DiffRequest {
                        from: crate::diff_engine::DiffSide::WorkingTree,
                        to: crate::diff_engine::DiffSide::WorkingTree,
                    },
                    result: None,
                    error: None,
                    running: true,
                    generation: 0,
                    overlay: true,
                    history_target: None,
                    revisions: None,
                    resolve_default: false,
                    text: Default::default(),
                });
                cx.notify();
            });
        });
        draw(&mut visual);
        let ptr = cached(&mut visual, &view).0;
        assert_ne!(ptr, previous, "entering diff (overlay on) must miss the cache");
        previous = ptr;

        visual.update(|_, app| {
            view.update(app, |view, cx| {
                view.diff.as_mut().expect("diff on").overlay = false;
                cx.notify();
            });
        });
        draw(&mut visual);
        let ptr = cached(&mut visual, &view).0;
        assert_ne!(ptr, previous, "flipping the diff overlay must miss the cache");
        previous = ptr;

        visual.update(|_, app| {
            view.update(app, |view, cx| {
                view.diff.as_mut().expect("diff on").generation += 1;
                cx.notify();
            });
        });
        draw(&mut visual);
        let ptr = cached(&mut visual, &view).0;
        assert_ne!(ptr, previous, "bumping the diff generation must miss the cache");

        let _ = std::fs::remove_dir_all(&root);
    }

    /// Judge (Stage B): behavioural `render_count` test. A notify-causing action
    /// (select) must re-render; a no-op scroll step at an extreme zoom (factor 1,
    /// viewport provably unchanged, so `on_scroll` must not notify) and a plain
    /// mouse-move with no drag must not re-render at all.
    #[gpui::test]
    fn judge_render_count_moves_on_select_not_on_noop_scroll_or_plain_move(
        cx: &mut gpui::TestAppContext,
    ) {
        let (root, view, mut visual) = stage4_two_card_store(cx);
        let b = "y".repeat(32);
        let draw = |visual: &mut gpui::VisualTestContext| {
            visual.update(|window, app| {
                window.draw(app).clear(app);
            });
            visual.run_until_parked();
        };
        let count = |visual: &mut gpui::VisualTestContext,
                     view: &gpui::Entity<AppView>| {
            visual.update(|_, app| view.read_with(app, |view: &AppView, _| view.render_count))
        };
        draw(&mut visual);
        let baseline = count(&mut visual, &view);
        assert!(baseline > 0, "fixture: mounting must have rendered");

        // Park the viewport at an extreme zoom well above the old 2.5 ceiling,
        // then draw so any render caused by the setup itself is inside the baseline.
        visual.update(|_, app| {
            view.update(app, |view, _cx| {
                view.viewport.zoom = 1000.;
                view.viewport.pan = (13., 7.);
            });
        });
        draw(&mut visual);
        let baseline = count(&mut visual, &view);
        // Control: parked pumps with no intervening action must not re-render, or
        // the harness renders unconditionally and this oracle cannot see notify.
        visual.run_until_parked();
        visual.run_until_parked();
        assert_eq!(
            count(&mut visual, &view),
            baseline,
            "control: bare draws with no intervening action must not re-render"
        );
        let pane_bounds = visual
            .update(|_, app| {
                view.read_with(app, |view: &AppView, _| view.graph_pane_bounds)
            })
            .expect("the pane must have measured itself on prepaint");

        // A zero wheel delta gives zoom factor 1 at any zoom, so the viewport is
        // unchanged (even at zoom 1000) and on_scroll must stay silent.
        visual.simulate_event(ScrollEvent {
            position: pane_bounds.center(),
            delta: ScrollDelta::Pixels(point(px(0.), px(0.))),
            ..Default::default()
        });
        visual.run_until_parked();
        let viewport_after_scroll = visual.update(|_, app| {
            view.read_with(app, |view: &AppView, _| view.viewport)
        });
        assert_eq!(
            count(&mut visual, &view),
            baseline,
            "a no-op scroll at extreme zoom must not notify (render_count must not move)"
        );
        assert_eq!(
            viewport_after_scroll,
            Viewport {
                pan: (13., 7.),
                zoom: 1000.
            },
            "fixture: the no-op scroll really left the viewport unchanged"
        );

        // Plain mouse-move, no button, at an empty corner of the pane: no drag, so
        // the pane's move handler must not notify.
        let corner = point(
            pane_bounds.origin.x + px(4.),
            pane_bounds.origin.y + px(4.),
        );
        visual.simulate_mouse_move(corner, None, Default::default());
        visual.run_until_parked();
        assert_eq!(
            count(&mut visual, &view),
            baseline,
            "a plain mouse-move without drag must not re-render"
        );

        // Positive control: select notifies, so a parked pump must render again.
        visual.update(|_, app| {
            view.update(app, |view, cx| view.select(b, cx));
        });
        visual.run_until_parked();
        assert!(
            count(&mut visual, &view) > baseline,
            "select must notify and re-render (render_count must move)"
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    /// Behavioural floor: zooming out across the looser floor clamps the zoom to
    /// `zoom_out_floor` while keeping the cursor-anchored pan. It must NOT land on
    /// the centred `Viewport::fit` viewport.
    #[gpui::test]
    fn on_scroll_zoom_out_clamps_to_the_looser_floor_and_keeps_the_anchor(
        cx: &mut gpui::TestAppContext,
    ) {
        let (root, view, mut visual) = stage4_two_card_store(cx);
        visual.update(|window, app| {
            window.draw(app).clear(app);
        });
        visual.run_until_parked();
        let (bounds, fit, pane_bounds) = visual.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                let layout = view.layout.as_ref().expect("layout");
                (
                    layout.bounds,
                    layout.zoom_to_fit,
                    view.graph_pane_bounds.expect("pane bounds measured"),
                )
            })
        });
        let pane = (fx(pane_bounds.size.width), fx(pane_bounds.size.height));
        let fit_zoom = Viewport::fit_zoom(&bounds, pane);
        let floor = contract_zoom_out_floor(&bounds, pane);
        assert!(
            floor.is_finite() && floor > 0.0 && floor < fit_zoom,
            "fixture: the looser floor must be usable and below fit: floor={floor} fit={fit_zoom}"
        );
        let fit_view = Viewport::fit(&bounds, pane, &fit);
        let old = Viewport { pan: (17., -23.), zoom: floor * 8.0 };
        visual.update(|_, app| {
            view.update(app, |view, _cx| view.viewport = old);
        });
        let centre = pane_bounds.center();
        let local = (
            fx(centre.x) - fx(pane_bounds.origin.x),
            fx(centre.y) - fx(pane_bounds.origin.y),
        );
        let anchor = zoom_anchor(local, pane);
        let ratio = floor / old.zoom;
        let expected_pan = (
            anchor.0 - (anchor.0 - old.pan.0) * ratio,
            anchor.1 - (anchor.1 - old.pan.1) * ratio,
        );
        visual.simulate_event(ScrollEvent {
            position: centre,
            delta: ScrollDelta::Pixels(point(px(0.), px(2000.))),
            ..Default::default()
        });
        visual.run_until_parked();
        let after = visual.update(|_, app| {
            view.read_with(app, |view: &AppView, _| view.viewport)
        });
        close(
            after.zoom,
            floor,
            floor * 1e-5 + 1e-6,
            "crossing the looser floor clamps the zoom",
        );
        close_point(
            after.pan,
            expected_pan,
            1e-3,
            "crossing the floor keeps the cursor anchor",
        );
        assert_ne!(after, fit_view, "manual zoom must not snap to the fit viewport");
        assert!(
            (after.pan.0 - fit_view.pan.0).abs() > 1e-3
                || (after.pan.1 - fit_view.pan.1).abs() > 1e-3,
            "the clamped pan must not be the centred fit pan: after={after:?} fit={fit_view:?}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Repeating zoom-out at the looser floor is a no-op: the viewport is unchanged
    /// and `on_scroll` does not notify (render_count stays put).
    #[gpui::test]
    fn on_scroll_zoom_out_at_the_looser_floor_is_a_noop(cx: &mut gpui::TestAppContext) {
        let (root, view, mut visual) = stage4_two_card_store(cx);
        visual.update(|window, app| {
            window.draw(app).clear(app);
        });
        visual.run_until_parked();
        let (bounds, pane_bounds) = visual.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                let layout = view.layout.as_ref().expect("layout");
                (
                    layout.bounds,
                    view.graph_pane_bounds.expect("pane bounds measured"),
                )
            })
        });
        let pane = (fx(pane_bounds.size.width), fx(pane_bounds.size.height));
        let floor_view = Viewport {
            pan: (17., -23.),
            zoom: contract_zoom_out_floor(&bounds, pane),
        };
        visual.update(|_, app| {
            view.update(app, |view, _cx| view.viewport = floor_view);
        });
        let count = |visual: &mut gpui::VisualTestContext,
                     view: &gpui::Entity<AppView>| {
            visual.update(|_, app| view.read_with(app, |view: &AppView, _| view.render_count))
        };
        let baseline = count(&mut visual, &view);
        visual.simulate_event(ScrollEvent {
            position: pane_bounds.center(),
            delta: ScrollDelta::Pixels(point(px(0.), px(2000.))),
            ..Default::default()
        });
        visual.run_until_parked();
        let after = visual.update(|_, app| {
            view.read_with(app, |view: &AppView, _| view.viewport)
        });
        assert_eq!(after, floor_view, "zoom-out at the looser floor must leave the viewport unchanged");
        assert_eq!(
            count(&mut visual, &view),
            baseline,
            "zoom-out at the floor must not notify"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Judge (review): once the pane grows (or the layout changes), the current zoom
    /// can sit BELOW the new looser floor. A zoom-out step must then be a no-op: it
    /// must never snap the viewport back UP to the floor (that is a zoom-in).
    #[gpui::test]
    fn on_scroll_zoom_out_below_the_looser_floor_does_not_zoom_in(
        cx: &mut gpui::TestAppContext,
    ) {
        let (root, view, mut visual) = stage4_two_card_store(cx);
        visual.update(|window, app| {
            window.draw(app).clear(app);
        });
        visual.run_until_parked();
        let (bounds, pane_bounds) = visual.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                let layout = view.layout.as_ref().expect("layout");
                (
                    layout.bounds,
                    view.graph_pane_bounds.expect("pane bounds measured"),
                )
            })
        });
        let pane = (fx(pane_bounds.size.width), fx(pane_bounds.size.height));
        let floor = contract_zoom_out_floor(&bounds, pane);
        // Simulate a viewport left below the floor by a pane/layout change.
        let below = Viewport { pan: (11., -13.), zoom: floor * 0.5 };
        visual.update(|_, app| {
            view.update(app, |view, _cx| view.viewport = below);
        });
        let count = |visual: &mut gpui::VisualTestContext,
                     view: &gpui::Entity<AppView>| {
            visual.update(|_, app| view.read_with(app, |view: &AppView, _| view.render_count))
        };
        let baseline = count(&mut visual, &view);
        visual.simulate_event(ScrollEvent {
            position: pane_bounds.center(),
            delta: ScrollDelta::Pixels(point(px(0.), px(2000.))),
            ..Default::default()
        });
        visual.run_until_parked();
        let after = visual.update(|_, app| {
            view.read_with(app, |view: &AppView, _| view.viewport)
        });
        assert_eq!(
            after, below,
            "a zoom-out below the looser floor must be a no-op, not a snap back up to the floor"
        );
        assert_eq!(
            count(&mut visual, &view),
            baseline,
            "a zoom-out below the looser floor must not notify"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Judge (review): an unusable wheel delta (infinite, so the zoom factor
    /// underflows to 0) must be ignored atomically like `Viewport::zoom_at`
    /// ignores an invalid factor -- it must not be treated as a crossing of the
    /// looser floor.
    #[gpui::test]
    fn on_scroll_ignores_a_non_finite_zoom_delta(cx: &mut gpui::TestAppContext) {
        let (root, view, mut visual) = stage4_two_card_store(cx);
        visual.update(|window, app| {
            window.draw(app).clear(app);
        });
        visual.run_until_parked();
        let (bounds, pane_bounds) = visual.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                let layout = view.layout.as_ref().expect("layout");
                (
                    layout.bounds,
                    view.graph_pane_bounds.expect("pane bounds measured"),
                )
            })
        });
        let pane = (fx(pane_bounds.size.width), fx(pane_bounds.size.height));
        let floor = contract_zoom_out_floor(&bounds, pane);
        let start = Viewport { pan: (17., -23.), zoom: floor * 4.0 };
        visual.update(|_, app| {
            view.update(app, |view, _cx| view.viewport = start);
        });
        visual.simulate_event(ScrollEvent {
            position: pane_bounds.center(),
            delta: ScrollDelta::Pixels(point(px(0.), px(f32::INFINITY))),
            ..Default::default()
        });
        visual.run_until_parked();
        let after = visual.update(|_, app| {
            view.read_with(app, |view: &AppView, _| view.viewport)
        });
        assert_eq!(after, start, "an infinite wheel delta must not move the viewport");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Judge (review): zoom-in from the looser floor still works and is not clamped.
    #[gpui::test]
    fn on_scroll_zoom_in_from_the_looser_floor_is_unbounded(cx: &mut gpui::TestAppContext) {
        let (root, view, mut visual) = stage4_two_card_store(cx);
        visual.update(|window, app| {
            window.draw(app).clear(app);
        });
        visual.run_until_parked();
        let (bounds, pane_bounds) = visual.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                let layout = view.layout.as_ref().expect("layout");
                (
                    layout.bounds,
                    view.graph_pane_bounds.expect("pane bounds measured"),
                )
            })
        });
        let pane = (fx(pane_bounds.size.width), fx(pane_bounds.size.height));
        let floor_view = Viewport {
            pan: (17., -23.),
            zoom: contract_zoom_out_floor(&bounds, pane),
        };
        visual.update(|_, app| {
            view.update(app, |view, _cx| view.viewport = floor_view);
        });
        visual.simulate_event(ScrollEvent {
            position: pane_bounds.center(),
            delta: ScrollDelta::Pixels(point(px(0.), px(-2000.))),
            ..Default::default()
        });
        visual.run_until_parked();
        let after = visual.update(|_, app| {
            view.read_with(app, |view: &AppView, _| view.viewport)
        });
        assert!(
            after.zoom > floor_view.zoom,
            "zoom-in from the looser floor must raise the zoom: {} -> {}",
            floor_view.zoom,
            after.zoom
        );
        assert!(
            after.zoom.is_finite() && after.pan.0.is_finite() && after.pan.1.is_finite(),
            "zoom-in from the looser floor must stay finite: {after:?}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// With no layout there is no fit-derived floor: zoom-out stays unbounded
    /// (guarded by a 0.0 floor) instead of inventing a fixed absolute limit.
    #[gpui::test]
    fn on_scroll_zoom_out_without_a_layout_is_unbounded(cx: &mut gpui::TestAppContext) {
        let (root, view, mut visual) = stage4_two_card_store(cx);
        visual.update(|window, app| {
            window.draw(app).clear(app);
        });
        visual.run_until_parked();
        let pane_bounds = visual.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                view.graph_pane_bounds.expect("pane bounds measured")
            })
        });
        let start = Viewport { pan: (5., -7.), zoom: 0.05 };
        visual.update(|_, app| {
            view.update(app, |view, _cx| {
                view.layout = None;
                view.viewport = start;
            });
        });
        visual.simulate_event(ScrollEvent {
            position: pane_bounds.center(),
            delta: ScrollDelta::Pixels(point(px(0.), px(2000.))),
            ..Default::default()
        });
        visual.run_until_parked();
        let after = visual.update(|_, app| {
            view.read_with(app, |view: &AppView, _| view.viewport)
        });
        assert!(
            after.zoom < start.zoom,
            "without a layout zoom-out must stay unbounded: {} -> {}",
            start.zoom,
            after.zoom
        );
        assert!(
            after.zoom.is_finite()
                && after.zoom > 0.0
                && after.pan.0.is_finite()
                && after.pan.1.is_finite(),
            "without a layout the viewport must stay finite: {after:?}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// The pane surface must measure itself (`on_prepaint`) into the
    /// `graph_pane_bounds` field, which `AppView::new` initializes.
    #[test]
    fn stage_b_graph_pane_bounds_are_measured_on_prepaint_and_initialized() {
        let pane = stage3_pane_source();
        let prepaint_at = pane
            .find(".on_prepaint(")
            .expect("the graph pane surface must measure itself with on_prepaint");
        let prepaint = stage3_call_source(&pane[prepaint_at..], ".on_prepaint(")
            .expect("balanced on_prepaint call");
        assert!(
            prepaint.contains("graph_pane_bounds"),
            "on_prepaint must store the measured bounds into graph_pane_bounds: {prepaint:?}"
        );
        let view_src = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/view.rs"))
            .expect("read view source");
        let production = view_src
            .split("\n#[cfg(test)]\nmod tests {")
            .next()
            .expect("view production");
        assert!(
            production.contains("graph_pane_bounds"),
            "AppView must declare a graph_pane_bounds field"
        );
        let new_at = production.find("pub fn new(").expect("AppView::new");
        let new_region = &production[new_at..(new_at + 6000).min(production.len())];
        assert!(
            new_region.contains("graph_pane_bounds:"),
            "AppView::new must initialize graph_pane_bounds: {new_region:?}"
        );
    }

    // -----------------------------------------------------------------------------------
    // Stage B.3: no hover tooltip while dragging.

    /// While a pan (`view.drag`) or a card drag (`view.card_drag`) is in
    /// progress, cards must be plain positioned cards (same geometry,
    /// handlers and menu), not wrapped in a HoverCard. The drag condition
    /// must gate the HoverCard construction in the render loop, with the
    /// plain branch adding the positioned card to the surface directly.
    #[test]
    fn stage_b_no_hover_tooltip_while_dragging() {
        let pane = stage3_pane_source();
        let hover_at = pane.find("HoverCard::new(").expect("HoverCard construction");
        let before_hover = &pane[..hover_at];
        let pan_at = before_hover
            .find("drag.is_some()")
            .expect("pan-drag check (view.drag.is_some()) must gate the HoverCard before it is built");
        let card_drag_at = before_hover
            .find("card_drag.is_some()")
            .expect("card-drag check (view.card_drag.is_some()) must gate the HoverCard before it is built");
        let gate_at = pan_at.min(card_drag_at);
        let plain_branch = &pane[gate_at..hover_at];
        assert!(
            plain_branch.contains(".absolute()"),
            "the dragging branch must position the plain card absolutely (same geometry, no wrapper): {plain_branch:?}"
        );
        assert!(
            plain_branch.contains("surface.child("),
            "the dragging branch must add the plain positioned card to the surface directly: {plain_branch:?}"
        );
    }

    // -----------------------------------------------------------------------------------
    // Stage B.4: hover tooltip cleanup.

    /// The hover content builder must not carry a digest, node ids, or Tag
    /// pills; the title is TEXT_LARGE, kind/type stays plain muted text, and
    /// badges/warnings render as plain coloured text lines.
    #[test]
    fn stage_b_hover_content_has_no_digest_no_pills_and_no_ids() {
        let production = stage_b_production();
        let pane = stage3_pane_source();
        let real = stage3_real_card_source(&pane);

        let struct_at = production
            .find("struct CardHoverDetails")
            .expect("CardHoverDetails struct");
        let struct_end = production[struct_at..]
            .find("fn render_pane(")
            .map(|offset| struct_at + offset)
            .unwrap_or(production.len());
        let details = &production[struct_at..struct_end];
        assert!(
            !details.to_lowercase().contains("digest"),
            "CardHoverDetails must have no digest field: {details:?}"
        );
        assert!(
            !details.contains("short"),
            "CardHoverDetails must not carry the node short id: {details:?}"
        );

        // Dedupe-first restructure: labels are built/deduped in the `seen` loop
        // immediately before the `CardHoverDetails` literal, so the construction
        // region starts there.
        let build_at = real.find("let mut seen").expect("hover details construction");
        let build_end = real[build_at..]
            .find("};")
            .map(|offset| build_at + offset + 2)
            .expect("end of hover details construction");
        let build = &real[build_at..build_end];
        assert!(
            !build.to_lowercase().contains("digest"),
            "hover construction must not copy a digest: {build:?}"
        );
        assert!(
            !build.contains("node.id") && !build.contains("node.short"),
            "hover construction must not copy the node id/short: {build:?}"
        );
        assert!(
            build.contains("hover_finding_label("),
            "hover findings must be humanized via hover_finding_label: {build:?}"
        );

        let hover_at = real.find("HoverCard::new(").expect("HoverCard construction");
        let hover_end = real[hover_at..]
            .find("surface = surface.child(")
            .map(|offset| hover_at + offset)
            .unwrap_or(real.len());
        let hover = &real[hover_at..hover_end];
        let content = stage3_call_source(hover, ".content(")
            .expect("hover content builder");
        let lower = content.to_lowercase();
        assert!(!lower.contains("digest"), "hover content must not render a digest: {content:?}");
        assert!(
            !content.contains("Tag::"),
            "hover content must not use Tag pills (plain coloured text lines instead): {content:?}"
        );
        assert!(
            !content.contains("node.id") && !content.contains("node.short"),
            "hover content must not render the node id/short: {content:?}"
        );
        assert!(
            content.contains("theme::TEXT_LARGE"),
            "hover title must use theme::TEXT_LARGE: {content:?}"
        );
        assert!(
            content.contains("kind_label") || content.contains("node.kind"),
            "kind/type line must stay: {content:?}"
        );
        assert!(
            content.contains("theme::MUTED"),
            "kind/type line must stay plain muted text: {content:?}"
        );
        let badges_at = content.find("badge").expect("badges in hover content");
        let badges_region = &content[badges_at..];
        assert!(
            badges_region.contains(".text_color("),
            "hover badges must render as plain coloured text, not pills: {badges_region:?}"
        );
    }

    /// RED (user fix): hover tooltip puts the title at the top, drops the
    /// "N findings"/"1 finding" count header entirely, and renders the
    /// finding lines themselves in theme::WARN. The "N more findings"
    /// overflow line stays muted, plain text, only when `more_findings` is
    /// non-empty (construction keeps the >3 distinct-findings threshold).
    /// `finding_total` may remain in CardHoverDetails/construction for that
    /// more-line computation, but the content builder must not render a
    /// count header from it.
    #[test]
    fn stage_b_hover_title_first_warn_findings_no_count_header() {
        let pane = stage3_pane_source();
        let real = stage3_real_card_source(&pane);
        let hover_at = real.find("HoverCard::new(").expect("HoverCard construction");
        let hover_end = real[hover_at..]
            .find("surface = surface.child(")
            .map(|offset| hover_at + offset)
            .unwrap_or(real.len());
        let hover = &real[hover_at..hover_end];
        let content = stage3_call_source(hover, ".content(").expect("hover content builder");
        let compact = stage_b_compact(content);
        let mut violations: Vec<String> = Vec::new();

        // (1) Title first: in rendered child order inside the body builder,
        // the title element (TEXT_LARGE + node.title) precedes the kind/type
        // line. Search from `let mut body` so a hoisted `let kind_label`
        // above the builder does not count as the rendered kind line; the
        // kind line is its first rendered use after the body starts.
        let body_at = content
            .find("let mut body")
            .or_else(|| content.find("let body"));
        match body_at {
            Some(body_at) => {
                let after_body = &content[body_at..];
                let title_at = after_body.find("node.title");
                let kind_at = after_body
                    .find("kind_label")
                    .or_else(|| after_body.find("node.kind"));
                match (title_at, kind_at) {
                    (Some(title_at), Some(kind_at)) if title_at < kind_at => {}
                    (Some(_), Some(_)) => violations.push(format!(
                        "title must precede the kind/type line in the content builder (title at {title_at:?}, kind at {kind_at:?}): {content:?}"
                    )),
                    _ => violations.push(format!(
                        "content builder must render both node.title and the kind/type line: {content:?}"
                    )),
                }
                if let Some(title_at) = title_at {
                    let ctx = &after_body[title_at.saturating_sub(200)..title_at];
                    if !ctx.contains("theme::TEXT_LARGE") {
                        violations.push(format!(
                            "the (first) title element must be TEXT_LARGE: {ctx:?} in {content:?}"
                        ));
                    }
                }
            }
            None => violations.push(format!(
                "content builder must build a body div: {content:?}"
            )),
        }

        // (2) No count header in the content builder: no "{} findings" /
        // "1 finding" construction, and no finding_total reference at all
        // in content (it may remain in the struct/construction).
        for banned in ["\"{} findings\"", "\"1 finding\"", "\"{} finding\""] {
            if content.contains(banned) {
                violations.push(format!(
                    "hover content must not render a findings count header ({banned}): {content:?}"
                ));
            }
        }
        if content.contains("finding_total") {
            violations.push(format!(
                "hover content must not reference finding_total (no count header; finding_total may remain only in CardHoverDetails/construction): {content:?}"
            ));
        }

        // (3) Finding lines themselves in WARN: the `for line in &node.findings`
        // loop divs (not a header above them) get .text_color(*theme::WARN).
        let loop_at = content
            .find("for line in &node.findings")
            .or_else(|| content.find("for line in"));
        match loop_at {
            Some(loop_at) => {
                let rest = &content[loop_at..];
                let end = rest
                    .find("more_findings")
                    .unwrap_or_else(|| rest.len().min(400));
                let loop_region = &rest[..end];
                let loop_compact = stage_b_compact(loop_region);
                if !loop_compact.contains(".text_color(*theme::WARN)") {
                    violations.push(format!(
                        "findings loop divs must get .text_color(*theme::WARN): {loop_region:?}"
                    ));
                }
                if !loop_compact.contains("line.clone()") {
                    violations.push(format!(
                        "findings loop must still render each line: {loop_region:?}"
                    ));
                }
            }
            None => violations.push(format!(
                "content builder must keep a findings loop over node.findings: {content:?}"
            )),
        }

        // Guards (already true, must stay true): the more-line is muted plain
        // text and only rendered when more_findings is non-empty; construction
        // keeps the >3 threshold and the more-findings wording.
        if !compact.contains("if!node.more_findings.is_empty()") {
            violations.push(format!(
                "more-line must be gated on !node.more_findings.is_empty(): {content:?}"
            ));
        } else if let Some(more_at) = content.find("more_findings.is_empty()") {
            let region_end = (more_at + 300).min(content.len());
            let region = stage_b_compact(&content[more_at..region_end]);
            if !region.contains(".text_color(*theme::MUTED)") || !region.contains("more_findings") {
                violations.push(format!(
                    "more-line must stay muted plain text (theme::MUTED + more_findings): {region:?}"
                ));
            }
        }
        let construction = stage_b_compact(&real[..hover_at]);
        if !construction.contains("finding_total>3")
            || !real[..hover_at].contains("\"1 more finding\"")
            || !real[..hover_at].contains("\"{} more findings\"")
        {
            violations.push(format!(
                "construction must keep the >3 more-findings threshold/wording (finding_total>3, \"1 more finding\", \"{{}} more findings\"): {:?}",
                &real[..hover_at]
            ));
        }

        assert!(
            violations.is_empty(),
            "hover tooltip user fixes not implemented yet (RED): {}",
            violations.join("; ")
        );
    }

    /// `hover_finding_label(code, line)` maps finding codes to human phrases
    /// with no ids (e.g. "no-rationale <32-char id>" -> "No rationale", once),
    /// and the findings construction dedupes identical labels so no warning —
    /// in particular "No rationale" — appears twice. Unknown codes fall back
    /// to the line with 32-char (and short) ids stripped.
    #[test]
    fn stage_b_hover_finding_label_humanizes_codes_without_ids_and_dedupes() {
        let production = stage_b_production();
        let body = stage_b_fn_body(&production, "fn hover_finding_label(");
        let compact = stage_b_compact(body);
        assert!(
            compact.contains("hover_finding_label(code:") && compact.contains("line:") && compact.contains("->String"),
            "hover_finding_label signature must be (code, line) -> String: {body:?}"
        );
        for (code, phrase) in [
            ("no-rationale", "No rationale"),
            ("missing-rationale", "Missing rationale"),
            ("missing_rationale", "Missing rationale"),
        ] {
            assert!(
                body.contains(code) && body.contains(phrase),
                "code {code:?} must map to {phrase:?}: {body:?}"
            );
        }
        for phrase in ["Stale pin", "Drifted claim", "Unpinned", "Dangling pin", "In a cycle", "Orphan"] {
            assert!(
                body.contains(phrase),
                "hover_finding_label must humanize a finding as {phrase:?}: {body:?}"
            );
        }
        assert!(
            stage_b_contains_any(
                &compact,
                &["is_ascii_hexdigit", "32", "filter(", "split_whitespace", "retain("]
            ),
            "the fallback must strip 32-char (and short) ids from the line: {body:?}"
        );
        assert!(
            compact.contains(">=32") && compact.contains(">=64"),
            "the fallback must drop tokens containing >=32-char deccy or >=64-char hex runs: {body:?}"
        );
        assert!(
            !compact.contains("no-rationale{") || body.contains("\"No rationale\""),
            "the no-rationale label must be the phrase, not the raw code token: {body:?}"
        );

        // Dedupe: identical labels (above all "No rationale") appear once.
        // Dedupe-first restructure: the `seen` loop now sits immediately before
        // the `CardHoverDetails` literal, so the region starts there.
        let pane = stage3_pane_source();
        let real = stage3_real_card_source(&pane);
        let build_at = real.find("let mut seen").expect("hover construction");
        let hover_at = real.find("HoverCard::new(").expect("HoverCard construction");
        let region = &real[build_at..hover_at];
        assert!(
            region.contains("hover_finding_label("),
            "findings must be built through hover_finding_label: {region:?}"
        );
        let region_compact = stage_b_compact(&region);
        assert!(
            region.contains("\"1 more finding\""),
            "a single hidden finding must read as the singular more-finding text: {region:?}"
        );
        assert!(
            region_compact.contains("finding_total-3==1") || region_compact.contains("more==1"),
            "the singular branch must trigger when finding_total - 3 == 1: {region:?}"
        );
        assert!(
            region.contains("\"{} more findings\""),
            "the plural branch must keep the more-findings format: {region:?}"
        );
        assert!(
            stage_b_contains_any(&region, &["dedup", "unique", "seen", "BTreeSet", "HashSet"]) || {
                let content_at = real[hover_at..].find(".content(").map(|offset| hover_at + offset);
                content_at.is_some_and(|at| {
                    stage_b_contains_any(&real[at..], &["dedup", "unique", "seen", "BTreeSet", "HashSet"])
                })
            },
            "hover findings must be deduped so each warning (incl. No rationale) appears once: {region:?}"
        );
    }

    // -----------------------------------------------------------------------------------
    // Stage B (group-by-type wiring): grouped default layout, no free drag
    // while grouped, lane/polylines painted behind edges, lane headers.

    /// Behavioural: a store whose settings say `groupByType:true` (the default)
    /// mounts through `layout_by_type`: the layout carries type lanes covering
    /// both cards, and a manual centre recorded in `positions` is ignored (the
    /// grouped rect wins) while the manual entry itself is kept untouched.
    #[gpui::test]
    fn stage_b_grouped_default_layout_has_lanes_and_ignores_manual_positions(
        cx: &mut gpui::TestAppContext,
    ) {
        let (root, view, visual) = stage4_two_card_store_grouped(cx, true);
        let a = "z".repeat(32);
        let b = "y".repeat(32);
        visual.update(|window, app| window.draw(app).clear(app));
        visual.run_until_parked();
        let (lane_labels, lane_members, grouped_rect) = visual.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                let layout = view.layout.as_ref().expect("grouped fixture layout");
                let model = view.model.as_ref().expect("grouped fixture model");
                let expected = crate::layout::layout_by_type(model, false);
                let expected_rect = expected
                    .cards
                    .iter()
                    .find(|card| card.id == a)
                    .expect("card a in grouped layout")
                    .rect;
                (
                    layout.lanes.iter().map(|lane| lane.label.clone()).collect::<Vec<_>>(),
                    layout
                        .lanes
                        .iter()
                        .flat_map(|lane| lane.members.iter().cloned())
                        .collect::<Vec<_>>(),
                    expected_rect,
                )
            })
        });
        assert!(
            !lane_labels.is_empty(),
            "grouped layout must carry at least one type lane, got labels {lane_labels:?}"
        );
        assert!(
            lane_labels.iter().any(|label| label == "text"),
            "the two `text` cards must sit in a lane labelled by type name, got {lane_labels:?}"
        );
        assert!(
            lane_members.contains(&a) && lane_members.contains(&b),
            "every card must be a lane member, got {lane_members:?}"
        );
        // A stale manual centre must not move the grouped card.
        visual.update(|_, app| {
            view.update(app, |view, _cx| {
                view.positions.insert(a.clone(), (9999., 9999.));
                view.rebuild_layout();
            });
        });
        visual.update(|window, app| window.draw(app).clear(app));
        let (rect, kept_manual) = visual.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                let rect = view
                    .layout
                    .as_ref()
                    .and_then(|layout| layout.cards.iter().find(|card| card.id == a))
                    .expect("card a after rebuild")
                    .rect;
                (rect, view.positions.get(&a).copied())
            })
        });
        assert_eq!(
            kept_manual,
            Some((9999., 9999.)),
            "manual positions must be kept untouched while grouped (toggling back restores them)"
        );
        assert!(
            (rect.x - grouped_rect.x).abs() < 0.01 && (rect.y - grouped_rect.y).abs() < 0.01,
            "grouped rebuild must ignore manual positions: got {rect:?}, grouped layout says {grouped_rect:?}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Behavioural guard: `groupByType:false` on disk mounts the flow layout
    /// (no lanes), so the toggle-off path stays a real, reachable mode.
    #[gpui::test]
    fn stage_b_flow_setting_layout_has_no_lanes(cx: &mut gpui::TestAppContext) {
        let (root, view, visual) = stage4_two_card_store_grouped(cx, false);
        visual.update(|window, app| window.draw(app).clear(app));
        visual.run_until_parked();
        let lanes = visual.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                view.layout.as_ref().expect("flow fixture layout").lanes.len()
            })
        });
        assert_eq!(lanes, 0, "flow layout must not carry type lanes");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Behavioural: in grouped mode pressing a card still selects it (and stops
    /// propagation, so no pan starts) but never starts a card drag, and a
    /// subsequent move writes no manual position and does not move the card.
    #[gpui::test]
    fn stage_b_grouped_card_press_selects_without_starting_a_drag(
        cx: &mut gpui::TestAppContext,
    ) {
        let (root, view, visual) = stage4_two_card_store_grouped(cx, true);
        let a = "z".repeat(32);
        visual.update(|window, app| window.draw(app).clear(app));
        visual.run_until_parked();
        let at = stage4_card_centre(visual, &view, &a);
        let rect_before = visual.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                view.layout
                    .as_ref()
                    .and_then(|layout| layout.cards.iter().find(|card| card.id == a))
                    .expect("card a laid out")
                    .rect
            })
        });
        visual.simulate_mouse_down(at, MouseButton::Left, Default::default());
        let (selected, card_drag, pan) = visual.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                (
                    view.selected.clone(),
                    view.card_drag.as_ref().map(|drag| drag.id.clone()),
                    view.drag.is_some(),
                )
            })
        });
        assert_eq!(
            selected.as_deref(),
            Some(a.as_str()),
            "a grouped card press must still select the card"
        );
        assert_eq!(
            card_drag.as_deref(),
            None,
            "a grouped card press must not set card_drag (free dragging is flow-only)"
        );
        assert!(!pan, "a grouped card press must stop propagation, not start a pan");
        let moved = point(px(f32::from(at.x) + 40.), px(f32::from(at.y) + 25.));
        visual.simulate_mouse_move(moved, Some(MouseButton::Left), Default::default());
        visual.simulate_mouse_down(moved, MouseButton::Left, Default::default());
        visual.simulate_mouse_up(moved, MouseButton::Left, Default::default());
        visual.update(|window, app| window.draw(app).clear(app));
        let (positions_has_a, rect_after) = visual.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                (
                    view.positions.contains_key(&a),
                    view.layout
                        .as_ref()
                        .and_then(|layout| layout.cards.iter().find(|card| card.id == a))
                        .expect("card a after move")
                        .rect,
                )
            })
        });
        assert!(
            !positions_has_a,
            "dragging in grouped mode must not write a manual position"
        );
        assert!(
            (rect_after.x - rect_before.x).abs() < 0.01
                && (rect_after.y - rect_before.y).abs() < 0.01,
            "the grouped card must not move under a drag attempt: {rect_before:?} -> {rect_after:?}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Behavioural contrast: the same press in flow mode (`groupByType:false`)
    /// still starts a card drag for the pressed card.
    #[gpui::test]
    fn stage_b_flow_card_press_still_starts_a_card_drag(cx: &mut gpui::TestAppContext) {
        let (root, view, visual) = stage4_two_card_store_grouped(cx, false);
        let a = "z".repeat(32);
        visual.update(|window, app| window.draw(app).clear(app));
        visual.run_until_parked();
        let at = stage4_card_centre(visual, &view, &a);
        visual.simulate_mouse_down(at, MouseButton::Left, Default::default());
        let (selected, card_drag) = visual.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                (
                    view.selected.clone(),
                    view.card_drag.as_ref().map(|drag| drag.id.clone()),
                )
            })
        });
        visual.simulate_mouse_up(at, MouseButton::Left, Default::default());
        assert_eq!(selected.as_deref(), Some(a.as_str()), "flow press must select");
        assert_eq!(
            card_drag.as_deref(),
            Some(a.as_str()),
            "flow press must start a card drag for the pressed card"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Source pin (paint has no headless oracle): `CanvasDraws` carries lane
    /// data built from `layout.lanes`, `paint_canvas` paints lanes before
    /// edges/ghosts, grouped `EdgeGeom.path` polylines are painted with the
    /// arrow on the last tangent, the flow cubic branch is retained, and the
    /// cache key constructed in `render_pane` includes the grouping state.
    #[test]
    fn stage_b_canvas_carries_lanes_paints_them_first_and_paints_edge_paths() {
        let production = stage_b_production();
        let draws = stage4_brace_block(&production, "struct CanvasDraws");
        assert!(
            draws.to_lowercase().contains("lane"),
            "CanvasDraws must include lane draw data: {draws:?}"
        );
        let edge_draw = stage4_brace_block(&production, "struct EdgeDraw");
        assert!(
            edge_draw.contains("path"),
            "EdgeDraw must carry the grouped polyline points: {edge_draw:?}"
        );
        let pane = stage3_pane_source();
        let lanes_at = pane
            .find("layout.lanes")
            .or_else(|| pane.find(".lanes"))
            .expect("render_pane must build draws from layout.lanes");
        let assembly_at = pane[lanes_at..]
            .find("CanvasDraws {")
            .map(|offset| lanes_at + offset)
            .expect("CanvasDraws assembly after lane draws");
        assert!(
            pane[lanes_at..assembly_at].to_lowercase().contains("lane")
                || pane[assembly_at..(assembly_at + 400).min(pane.len())]
                    .to_lowercase()
                    .contains("lane"),
            "lane draws must be assigned into CanvasDraws: lanes@{lanes_at} assembly@{assembly_at}"
        );
        let key_at = pane.find("CanvasCacheKey {").expect("cache key construction");
        let key_window = &pane[key_at..(key_at + 1400).min(pane.len())];
        assert!(
            key_window.contains("group_by_type"),
            "the constructed CanvasCacheKey must include the grouping state: {key_window:?}"
        );
        assert!(
            key_window.contains("group_layout"),
            "the constructed CanvasCacheKey must include the group layout mode: {key_window:?}"
        );
        let paint = stage_b_fn_body(&production, "fn paint_canvas(");
        let lane_paint_at = paint
            .to_lowercase()
            .find("lane")
            .expect("paint_canvas must paint lane fills/borders");
        let edge_paint_at = paint.find("for edge in").expect("paint_canvas edge loop");
        assert!(
            lane_paint_at < edge_paint_at,
            "lanes must paint before edges (behind them): lane@{lane_paint_at} edges@{edge_paint_at}: {paint:?}"
        );
        assert!(
            paint.contains(".path") && paint.contains("line_to("),
            "grouped EdgeGeom.path polylines must be painted with line segments: {paint:?}"
        );
        assert!(
            paint.contains("cubic_bezier_to("),
            "the flow cubic branch must be retained for empty paths: {paint:?}"
        );
        assert!(
            production.contains("path.last(")
                || stage_b_contains_any(&paint, &["path", "arrowhead(", "triangle"]),
            "the arrowhead must follow the last polyline tangent into the target"
        );
    }

    /// Source pin: lane headers are non-interactive labels showing the type
    /// name (`lane.label`, never colour alone) and member count, positioned
    /// from `lane.header`, coloured from the type's nodeColors colour with a
    /// muted fallback, and carrying no mouse handlers of their own.
    #[test]
    fn stage_b_lane_headers_label_count_and_colour_without_interaction() {
        let pane = stage3_pane_source();
        let lanes_at = pane
            .find("layout.lanes")
            .or_else(|| pane.find("for lane in"))
            .expect("render_pane must iterate layout.lanes for headers/draws");
        let cards_at = pane[lanes_at..]
            .find("for card in")
            .map(|offset| lanes_at + offset)
            .unwrap_or(pane.len());
        let region = &pane[lanes_at..cards_at.min(lanes_at + 4000)];
        assert!(
            pane.contains("lane.header") || region.contains("header"),
            "lane headers must be positioned from lane.header: {region:?}"
        );
        assert!(
            pane.contains("lane.label") || region.contains(".label"),
            "lane headers must show the type name label: {region:?}"
        );
        assert!(
            stage_b_contains_any(&pane, &["members.len()", ".len()"])
                && pane.contains("members"),
            "lane headers must show the member count: {region:?}"
        );
        assert!(
            stage_b_contains_any(
                &pane,
                &["color_for(", "node_colors", "settings::color_for"]
            ),
            "lane colours must derive from the type's nodeColors colour: {region:?}"
        );
        assert!(
            stage_b_contains_any(&pane, &["MUTED", "fallback", "unwrap_or"]),
            "lane colours need a muted/neutral fallback for invalid colours"
        );
        assert!(
            !region.contains("on_mouse_down")
                && !region.contains("on_mouse_up")
                && !region.contains("on_click"),
            "lane headers must be non-interactive (no handlers): {region:?}"
        );
    }

    /// Grouped lane/cluster headers are a fixed-height band: the header container
    /// clips its contents and the label is single-line, so a label can never wrap
    /// or spill vertically out of the header at any zoom. Text still scales with
    /// `theme::scale` so it shrinks/grows with the header geometry.
    #[test]
    fn grouped_lane_headers_are_clipped_nowrap_and_zoom_scaled() {
        let pane = stage3_pane_source();
        let lanes_at = pane
            .find("for lane in &layout.lanes")
            .or_else(|| pane.find("for lane in"))
            .expect("render_pane must iterate layout.lanes for headers");
        let cards_at = pane[lanes_at..]
            .find("for card in")
            .map(|offset| lanes_at + offset)
            .unwrap_or(pane.len());
        let region = &pane[lanes_at..cards_at];
        assert!(
            region.contains(".overflow_hidden()"),
            "the header container must clip to the header rect: {region:?}"
        );
        assert!(
            region.contains(".whitespace_nowrap()") || region.contains(".line_clamp(1)"),
            "the header label must be single-line/non-wrapping: {region:?}"
        );
        assert!(
            region.contains("theme::scale(theme::TEXT_SMALL, zoom)"),
            "header text must size via theme::scale so it tracks the lane geometry: {region:?}"
        );
    }

    // -----------------------------------------------------------------------------------
    // Judge (Stage B final): behavioural probes the GREEN source pins cannot prove:
    // header hit-testing, the toggle round-trip through disk, grouped polyline
    // screen-space draws + final-tangent arrows, and lane-colour cache coverage.

    /// A lane header has no handlers in source; prove it behaviourally: a press
    /// on the header band must reach the surface (start a pan, move the
    /// viewport) and a header click must behave like an empty-canvas click
    /// (deselect), never selecting/blocking as if the header were a card.
    #[gpui::test]
    fn judge_lane_header_press_starts_pan_and_click_deselects(cx: &mut gpui::TestAppContext) {
        let (root, view, visual) = stage4_two_card_store_grouped(cx, true);
        let b = "y".repeat(32);
        visual.update(|window, app| window.draw(app).clear(app));
        visual.run_until_parked();
        visual.update(|_, app| {
            view.update(app, |view, cx| view.select(b.clone(), cx));
        });
        visual.update(|window, app| window.draw(app).clear(app));
        visual.run_until_parked();
        let (at, pan_before) = visual.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                let layout = view.layout.as_ref().expect("grouped layout");
                let lane = layout.lanes.first().expect("at least one lane");
                let rect = screen_rect(&lane.header, &view.viewport);
                assert!(rect.w > 4. && rect.h > 4., "header rect must be pressable: {rect:?}");
                let centre = point(px(rect.x + rect.w * 0.5), px(rect.y + rect.h * 0.5));
                for card in &layout.cards {
                    let crect = screen_rect(&card.rect, &view.viewport);
                    assert!(
                        !(f32::from(centre.x) >= crect.x && f32::from(centre.x) <= crect.x + crect.w
                            && f32::from(centre.y) >= crect.y && f32::from(centre.y) <= crect.y + crect.h),
                        "premise: header centre {centre:?} must not sit on card {} {crect:?}",
                        card.id
                    );
                }
                (centre, view.viewport.pan)
            })
        });
        visual.simulate_mouse_down(at, MouseButton::Left, Default::default());
        let (pan_started, card_drag) = visual.update(|_, app| {
            view.read_with(app, |view: &AppView, _| (view.drag.is_some(), view.card_drag.is_some()))
        });
        assert!(pan_started, "a press on a lane header must start a canvas pan (header must not block it)");
        assert!(!card_drag, "a press on a lane header must not start a card drag");
        let moved = point(px(f32::from(at.x) + 30.), px(f32::from(at.y) + 12.));
        visual.simulate_mouse_move(moved, Some(MouseButton::Left), Default::default());
        visual.simulate_mouse_up(moved, MouseButton::Left, Default::default());
        let pan_after = visual.update(|_, app| view.read_with(app, |view: &AppView, _| view.viewport.pan));
        assert_ne!(pan_after, pan_before, "dragging from a lane header must pan the canvas");
        // A clean header click is an empty-canvas click: it deselects.
        visual.update(|_, app| {
            view.update(app, |view, cx| view.select(b.clone(), cx));
        });
        visual.simulate_mouse_down(at, MouseButton::Left, Default::default());
        visual.simulate_mouse_up(at, MouseButton::Left, Default::default());
        let selected = visual.update(|_, app| view.read_with(app, |view: &AppView, _| view.selected.clone()));
        assert_eq!(selected, None, "a clean click on a lane header must deselect like empty canvas");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Toggle round-trip end-to-end (not just source pins): grouped -> flow
    /// drops lanes, clears an active card drag, keeps manual positions and
    /// restores them in flow, persists each direction to settings.json, and
    /// requests a refit; flow -> grouped brings lanes back while still
    /// keeping (but ignoring) the manual centre.
    #[gpui::test]
    fn judge_toggle_group_by_type_roundtrip_persists_restores_positions_and_clears_drag(
        cx: &mut gpui::TestAppContext,
    ) {
        let (root, view, visual) = stage4_two_card_store_grouped(cx, true);
        let a = "z".repeat(32);
        visual.update(|window, app| window.draw(app).clear(app));
        visual.run_until_parked();
        visual.update(|_, app| {
            view.update(app, |view, _cx| {
                view.positions.insert(a.clone(), (9999., 9999.));
                view.card_drag = Some(CardDrag {
                    id: a.clone(),
                    start_screen: (0., 0.),
                    start_centre: (0., 0.),
                    moved: false,
                });
            });
        });
        // Capture fit_pending inside the same update: the harness may draw (and
        // consume the pending fit) before a later read.
        let fit_after_off = visual.update(|_, app| {
            view.update(app, |view, cx| {
                view.toggle_group_by_type(cx);
                view.fit_pending
            })
        });
        assert!(fit_after_off, "toggle must request a refit (fit_pending set by the toggle)");
        let settings_text = std::fs::read_to_string(root.join(".deccy/settings.json")).expect("settings persisted");
        assert!(settings_text.contains("\"groupByType\": false"), "toggle off must persist groupByType:false: {settings_text:?}");
        let (grouped, in_settings, lanes, card_drag, fit_pending, manual, centre) = visual.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                let layout = view.layout.as_ref().expect("layout after toggle off");
                let card = layout.cards.iter().find(|card| card.id == a).expect("card a");
                (
                    view.group_by_type,
                    view.settings.group_by_type,
                    layout.lanes.len(),
                    view.card_drag.is_some(),
                    view.fit_pending,
                    view.positions.get(&a).copied(),
                    card.rect.centre(),
                )
            })
        });
        assert!(!grouped && !in_settings, "toggle off must clear view+settings group_by_type");
        assert_eq!(lanes, 0, "flow layout after toggle off must have no lanes");
        assert!(!card_drag, "toggle must clear any active card drag");
        let _ = fit_pending; // consumed by the harness draw; asserted in-update above
        assert_eq!(manual, Some((9999., 9999.)), "manual positions must survive toggling to flow");
        assert!((centre.0 - 9999.).abs() < 1. && (centre.1 - 9999.).abs() < 1., "flow mode must restore the manual centre, got {centre:?}");
        let fit_after_on = visual.update(|_, app| {
            view.update(app, |view, cx| {
                view.toggle_group_by_type(cx);
                view.fit_pending
            })
        });
        assert!(fit_after_on, "toggle on must request a refit (fit_pending set by the toggle)");
        let settings_text = std::fs::read_to_string(root.join(".deccy/settings.json")).expect("settings persisted");
        assert!(settings_text.contains("\"groupByType\": true"), "toggle on must persist groupByType:true: {settings_text:?}");
        let (grouped, lanes, manual, centre, fit_pending) = visual.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                let layout = view.layout.as_ref().expect("layout after toggle on");
                let card = layout.cards.iter().find(|card| card.id == a).expect("card a");
                (view.group_by_type, layout.lanes.len(), view.positions.get(&a).copied(), card.rect.centre(), view.fit_pending)
            })
        });
        assert!(grouped, "toggle on must set group_by_type");
        assert!(lanes > 0, "grouped layout after toggle on must carry lanes");
        assert_eq!(manual, Some((9999., 9999.)), "manual positions must be kept (ignored) while grouped");
        assert!((centre.0 - 9999.).abs() > 100. || (centre.1 - 9999.).abs() > 100., "grouped mode must ignore the manual centre, got {centre:?}");
        let _ = fit_pending; // consumed by the harness draw; asserted in-update above
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Grouped polyline draws (behavioural, premise-checked on a premise->
    /// connector->conclusion store): every cached edge path is the layout
    /// path mapped through the viewport screen transform, first/last points
    /// are the screen start/end, and the arrowhead apex is the screen end
    /// with its base behind the apex along the final polyline tangent.
    #[gpui::test]
    fn judge_grouped_canvas_draws_carry_screen_polyline_and_final_tangent_arrow(
        cx: &mut gpui::TestAppContext,
    ) {
        use std::cell::RefCell;
        use std::rc::Rc;
        cx.update(|cx| {
            gpui::init(cx);
            gpui::component::init(cx);
            crate::theme::install(cx);
        });
        let unique = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
        let root = std::env::temp_dir().join(format!("deccy-judge-grouped-{}-{unique}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join(".deccy/nodes")).expect("nodes dir");
        std::fs::create_dir_all(root.join(".deccy/rationale")).expect("rationale dir");
        let premise = "z".repeat(32);
        let connector = "y".repeat(32);
        let conclusion = "x".repeat(32);
        let zero = "0".repeat(64);
        let decision = |id: &str, title: &str| {
            format!("{{\"claims\": {{}}, \"id\": \"{id}\", \"kind\": \"decision\", \"rationale\": null, \"title\": \"{title}\", \"type\": \"text\"}}\n")
        };
        std::fs::write(root.join(".deccy/nodes").join(format!("{premise}.json")), decision(&premise, "premise")).expect("premise fixture");
        std::fs::write(root.join(".deccy/nodes").join(format!("{conclusion}.json")), decision(&conclusion, "conclusion")).expect("conclusion fixture");
        std::fs::write(
            root.join(".deccy/nodes").join(format!("{connector}.json")),
            format!("{{\"claims\": {{}}, \"id\": \"{connector}\", \"kind\": \"connector\", \"rationale\": null, \"title\": \"link\", \"type\": \"non-contradiction\", \"head\": [{{\"at\": \"{zero}\", \"id\": \"{conclusion}\"}}], \"tail\": [{{\"at\": \"{zero}\", \"id\": \"{premise}\"}}]}}\n"),
        ).expect("connector fixture");
        std::fs::write(root.join(".deccy/settings.json"), "{\"groupByType\":true}\n").expect("settings fixture");
        let captured: Rc<RefCell<Option<gpui::Entity<AppView>>>> = Rc::new(RefCell::new(None));
        let capture = captured.clone();
        let store = root.clone();
        let (_, mut visual) = cx.add_window_view(|window, app| {
            let view = app.new(|cx| AppView::new(store, None, window, cx));
            *capture.borrow_mut() = Some(view.clone());
            gpui::component::Root::new(view, window, app)
        });
        let view = captured.borrow().clone().expect("captured view");
        visual.update(|window, app| window.draw(app).clear(app));
        visual.run_until_parked();
        visual.update(|window, app| window.draw(app).clear(app));
        visual.run_until_parked();
        // Collapsed by default only the premise lane shows; expand to the full
        // premise -> connector -> conclusion graph this premise-check describes.
        visual.update(|_, app| {
            view.update(app, |view, cx| view.expand_all(cx));
        });
        visual.update(|window, app| window.draw(app).clear(app));
        visual.run_until_parked();
        visual.update(|window, app| window.draw(app).clear(app));
        visual.run_until_parked();
        visual.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                let layout = view.layout.as_ref().expect("grouped layout");
                assert_eq!(layout.lanes.len(), 2, "premise: two type lanes, got {:#?}", layout.lanes);
                assert_eq!(layout.edges.len(), 2, "premise: premise->connector->conclusion edges, got {:#?}", layout.edges);
                let draws = view.canvas_draws_cache.as_ref().expect("canvas draws cached").1.clone();
                assert!(!draws.lanes.is_empty(), "grouped draws must carry lanes");
                assert_eq!(draws.edges.len(), layout.edges.len(), "draws edges must mirror layout edges");
                for (geom, draw) in layout.edges.iter().zip(draws.edges.iter()) {
                    assert!(geom.path.len() >= 2, "grouped layout path must have >=2 points: {geom:?}");
                    assert!(!draw.path.is_empty(), "grouped draw must carry a polyline, not the flow cubic: {geom:?}");
                    let expected: Vec<(f32, f32)> = geom.path.iter().map(|p| view.viewport.screen(*p)).collect();
                    assert_eq!(draw.path, expected, "draw path must be the layout path in screen space for {} -> {}", geom.from, geom.to);
                    assert_eq!(draw.path.first().copied(), Some(view.viewport.screen(geom.start)), "path must start at screen(start)");
                    assert_eq!(draw.path.last().copied(), Some(view.viewport.screen(geom.end)), "path must end at screen(end)");
                    assert_eq!(draw.start, view.viewport.screen(geom.start));
                    assert_eq!(draw.end, view.viewport.screen(geom.end));
                    let arrow = draw.arrow.expect("every grouped edge gets an arrowhead");
                    assert_eq!(arrow[0], draw.end, "arrowhead apex must be the screen end");
                    let penultimate = draw.path[draw.path.len() - 2];
                    let tangent = (draw.end.0 - penultimate.0, draw.end.1 - penultimate.1);
                    let base_centre = ((arrow[1].0 + arrow[2].0) * 0.5, (arrow[1].1 + arrow[2].1) * 0.5);
                    let back = (draw.end.0 - base_centre.0, draw.end.1 - base_centre.1);
                    assert!(tangent.0 * back.0 + tangent.1 * back.1 > 0., "arrowhead must point along the final tangent (penultimate {penultimate:?} -> end {:?}), base centre {base_centre:?}", draw.end);
                }
            });
        });
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Cache completeness for the new lane inputs: `CanvasDraws.lanes` fills
    /// are computed from `settings.node_colors`, so changing a type colour
    /// (and notifying, with no layout rebuild in between) must miss the
    /// canvas cache and repaint the lane in the new colour. A stale hit
    /// would leave lane fills in the old colour while headers re-render.
    #[gpui::test]
    fn judge_canvas_cache_recomputes_when_lane_node_colour_changes(cx: &mut gpui::TestAppContext) {
        let (root, view, visual) = stage4_two_card_store_grouped(cx, true);
        let draw = |visual: &mut gpui::VisualTestContext| {
            visual.update(|window, app| window.draw(app).clear(app));
            visual.run_until_parked();
        };
        let mut visual = visual;
        draw(&mut visual);
        draw(&mut visual);
        let lane_fill = |visual: &mut gpui::VisualTestContext| {
            visual.update(|_, app| {
                view.read_with(app, |view: &AppView, _| {
                    let draws = view.canvas_draws_cache.as_ref().expect("draws cached").1.clone();
                    assert!(!draws.lanes.is_empty(), "grouped draws must carry at least one lane");
                    let fill = draws.lanes[0].fill;
                    (fill.r, fill.g, fill.b)
                })
            })
        };
        let before = lane_fill(&mut visual);
        assert!(before.0 < 0.99 || before.1 > 0.01, "premise: lane fill must not already be pure red: {before:?}");
        visual.update(|_, app| {
            view.update(app, |view, cx| {
                view.settings.node_colors.insert("text".to_string(), "#ff0000".to_string());
                cx.notify();
            });
        });
        draw(&mut visual);
        let after = lane_fill(&mut visual);
        assert!(
            (after.0 - 1.).abs() < 0.01 && after.1.abs() < 0.01 && after.2.abs() < 0.01,
            "changing nodeColors for the lane type must recompute lane fills (pure red #ff0000), got before={before:?} after={after:?} (stale cache hit if unchanged)"
        );
        let _ = std::fs::remove_dir_all(&root);
    }


    // -----------------------------------------------------------------------------------
    // RED (diff rings/edges stage): canvas-level behaviour for marked edges, plus
    // source-level gates for card faces (chips/glyphs), card rings and the WARN
    // border, which have no cheaper seam. Marked edges must render solid, thick
    // (scale(2.2, zoom)) and in their mark colour; stale amber must vanish while
    // an answered overlay is displayed, amber meaning exclusively "changed".

    /// A three-node store (`a` tail -> connector `c` -> head `b`) whose pins sit at
    /// the zero digest, so both edges are stale, under a mounted view.
    fn red_diff_store<'a>(
        cx: &'a mut gpui::TestAppContext,
        name: &str,
    ) -> (
        std::path::PathBuf,
        gpui::Entity<AppView>,
        &'a mut gpui::VisualTestContext,
        String,
        String,
        String,
    ) {
        use std::cell::RefCell;
        use std::rc::Rc;

        cx.update(|cx| {
            gpui::init(cx);
            gpui::component::init(cx);
            crate::theme::install(cx);
        });
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |duration| duration.as_nanos());
        let root = std::env::temp_dir().join(format!(
            "deccy-red-diff-{name}-{}-{unique}-{}",
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join(".deccy/nodes")).expect("nodes dir");
        std::fs::create_dir_all(root.join(".deccy/rationale")).expect("rationale dir");
        let a = "z".repeat(32);
        let b = "y".repeat(32);
        let c = "x".repeat(32);
        let zero = "0".repeat(64);
        let decision = |id: &str, title: &str| {
            format!(
                "{{\"claims\":{{}},\"id\":\"{id}\",\"kind\":\"decision\",\"rationale\":null,\"title\":\"{title}\",\"type\":\"text\"}}\n"
            )
        };
        let connector = format!(
            "{{\"claims\":{{}},\"id\":\"{c}\",\"kind\":\"connector\",\"rationale\":null,\"title\":\"Check\",\"type\":\"review-criteria\",\"head\":[{{\"at\":\"{zero}\",\"id\":\"{b}\"}}],\"tail\":[{{\"at\":\"{zero}\",\"id\":\"{a}\"}}]}}\n"
        );
        for (id, body) in [
            (a.as_str(), decision(&a, "Premise")),
            (b.as_str(), decision(&b, "Conclusion")),
            (c.as_str(), connector),
        ] {
            std::fs::write(root.join(".deccy/nodes").join(format!("{id}.json")), body)
                .expect("write fixture node");
        }

        let captured: Rc<RefCell<Option<gpui::Entity<AppView>>>> = Rc::new(RefCell::new(None));
        let capture = captured.clone();
        let store = root.clone();
        let (_, visual) = cx.add_window_view(|window, app| {
            let view = app.new(|cx| AppView::new(store, None, window, cx));
            *capture.borrow_mut() = Some(view.clone());
            gpui::component::Root::new(view, window, app)
        });
        visual.update(|window, app| {
            window.draw(app).clear(app);
            window.draw(app).clear(app);
        });
        visual.run_until_parked();
        visual.update(|window, app| {
            window.draw(app).clear(app);
        });
        let view = captured.borrow().clone().expect("captured AppView");
        // Collapsed by default only the premise (a) shows; these edge tests draw
        // the full a -> c -> b graph outside diff mode as their control.
        visual.update(|_, app| {
            view.update(app, |view, cx| view.expand_all(cx));
        });
        (root, view, visual, a, b, c)
    }

    /// An answered comparison with `marks` and `graph.changed` carrying `changed`.
    fn red_result(
        marks: &[(&str, crate::diff_engine::Mark)],
        changed: Vec<deccy::diff::NodeChange>,
    ) -> crate::diff_engine::DiffResult {
        let mut map = std::collections::BTreeMap::new();
        for (id, mark) in marks {
            map.insert((*id).to_string(), *mark);
        }
        let mut graph = deccy::diff::diff(&deccy::diff::Snapshot::new(), &deccy::diff::Snapshot::new());
        graph.changed = changed;
        crate::diff_engine::DiffResult {
            from: crate::diff_engine::DiffSide::WorkingTree,
            to: crate::diff_engine::DiffSide::WorkingTree,
            graph,
            from_snapshot: deccy::diff::Snapshot::new(),
            to_snapshot: deccy::diff::Snapshot::new(),
            marks: map,
        }
    }

    fn red_draw(visual: &mut gpui::VisualTestContext) {
        visual.update(|window, app| {
            window.draw(app).clear(app);
        });
        visual.run_until_parked();
    }

    fn red_set_diff(
        visual: &mut gpui::VisualTestContext,
        view: &gpui::Entity<AppView>,
        result: Option<crate::diff_engine::DiffResult>,
    ) {
        visual.update(|_, app| {
            view.update(app, |view, cx| {
                view.diff = result.map(|result| crate::diff_view::DiffState {
                    request: crate::diff_engine::DiffRequest {
                        from: crate::diff_engine::DiffSide::WorkingTree,
                        to: crate::diff_engine::DiffSide::WorkingTree,
                    },
                    result: Some(std::rc::Rc::new(result)),
                    error: None,
                    running: false,
                    generation: 0,
                    overlay: true,
                    history_target: None,
                    revisions: None,
                    resolve_default: false,
                    text: Default::default(),
                });
                // Assigning `diff` directly bypasses toggle_diff's rebuild; the
                // layout must be rebuilt so the diff full-graph effective set draws.
                view.rebuild_layout();
                cx.notify();
            });
        });
        red_draw(visual);
    }

    /// The drawn edge `from -> to` as (colour, width, dashed, zoom), located by
    /// matching its endpoints against the laid-out cards' screen geometry.
    fn red_drawn_edge(
        visual: &mut gpui::VisualTestContext,
        view: &gpui::Entity<AppView>,
        from: &str,
        to: &str,
    ) -> (Rgba, f32, bool, f32) {
        visual.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                let draws = view
                    .canvas_draws_cache
                    .as_ref()
                    .expect("render_pane must store canvas draws in the cache")
                    .1
                    .clone();
                let layout = view.layout.as_ref().expect("a layout");
                let rect_of = |id: &str| {
                    let card = layout
                        .cards
                        .iter()
                        .find(|card| card.id == id)
                        .unwrap_or_else(|| panic!("card {id:?} not laid out"));
                    screen_rect(&card.rect, &view.viewport)
                };
                let fr = rect_of(from);
                let to_rect = rect_of(to);
                let start = (fr.x + fr.w * 0.5, fr.y + fr.h);
                let end = (to_rect.x + to_rect.w * 0.5, to_rect.y);
                let near = |actual: (f32, f32), expected: (f32, f32)| {
                    (actual.0 - expected.0).abs() < 1.0 && (actual.1 - expected.1).abs() < 1.0
                };
                let edge = draws
                    .edges
                    .iter()
                    .find(|edge| near(edge.start, start) && near(edge.end, end))
                    .unwrap_or_else(|| {
                        panic!("no drawn edge {from} -> {to} (start {start:?}, end {end:?}): {:?}",
                            draws.edges.iter().map(|e| (e.start, e.end)).collect::<Vec<_>>())
                    });
                (edge.color, edge.width, edge.dashed, draws.zoom)
            })
        })
    }

    fn red_rgb_matches(color: Rgba, expected: Rgba) -> bool {
        (color.r - expected.r).abs() < 1e-6
            && (color.g - expected.g).abs() < 1e-6
            && (color.b - expected.b).abs() < 1e-6
    }

    #[gpui::test]
    fn red_diff_overlay_suppresses_stale_warn_edge_tint(cx: &mut gpui::TestAppContext) {
        let (root, view, mut visual, a, b, c) = red_diff_store(cx, "stale-tint");
        red_draw(&mut visual);

        // Control (outside diff mode): both fixture edges are stale and WARN.
        for (from, to) in [(&a, &c), (&c, &b)] {
            let (color, _width, _dashed, _zoom) = red_drawn_edge(&mut visual, &view, from, to);
            assert!(
                red_rgb_matches(color, *theme::WARN),
                "outside diff mode a stale edge stays WARN ({from} -> {to}): {color:?}"
            );
        }

        // Under an answered overlay with no marks, stale amber is suppressed:
        // the edges render slate (EDGE), at the normal width.
        red_set_diff(&mut visual, &view, Some(red_result(&[], vec![])));
        for (from, to) in [(&a, &c), (&c, &b)] {
            let (color, width, _dashed, zoom) = red_drawn_edge(&mut visual, &view, from, to);
            assert!(
                red_rgb_matches(color, *theme::EDGE),
                "under an answered overlay a stale edge loses its WARN tint and renders slate ({from} -> {to}): {color:?}"
            );
            assert!(
                !red_rgb_matches(color, *theme::WARN),
                "amber in diff view means exclusively \"changed\" ({from} -> {to}): {color:?}"
            );
            close(width, theme::scale(1.4, zoom), 1e-4, "an unmarked edge keeps the normal width");
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[gpui::test]
    fn red_diff_added_edge_is_solid_ok_and_thick(cx: &mut gpui::TestAppContext) {
        let (root, view, mut visual, a, b, c) = red_diff_store(cx, "added-edge");
        red_set_diff(
            &mut visual,
            &view,
            Some(red_result(&[(&b, crate::diff_engine::Mark::Added)], vec![])),
        );
        let (color, width, dashed, zoom) = red_drawn_edge(&mut visual, &view, &c, &b);
        assert!(
            red_rgb_matches(color, *theme::OK),
            "an edge into an Added node renders in theme::OK green: {color:?}"
        );
        assert!(
            !dashed,
            "a diff-marked edge renders solid, never dashed (even when stale)"
        );
        close(width, theme::scale(2.2, zoom), 1e-4, "a marked edge is thicker than normal (scale(2.2, zoom))");
        assert!(width > theme::scale(1.4, zoom), "marked width {width} must beat the normal 1.4 scale at zoom {zoom}");

        // The other (unmarked, stale) edge renders slate at normal width.
        let (color, width, _dashed, _zoom) = red_drawn_edge(&mut visual, &view, &a, &c);
        assert!(
            red_rgb_matches(color, *theme::EDGE),
            "the unmarked stale edge renders slate under the overlay: {color:?}"
        );
        close(width, theme::scale(1.4, zoom), 1e-4, "an unmarked edge keeps the normal width");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[gpui::test]
    fn red_diff_removed_edge_is_solid_danger_and_thick(cx: &mut gpui::TestAppContext) {
        let (root, view, mut visual, a, _b, c) = red_diff_store(cx, "removed-edge");
        red_set_diff(
            &mut visual,
            &view,
            Some(red_result(&[(&a, crate::diff_engine::Mark::Removed)], vec![])),
        );
        let (color, width, dashed, zoom) = red_drawn_edge(&mut visual, &view, &a, &c);
        assert!(
            red_rgb_matches(color, *theme::DANGER),
            "an edge from a Removed node renders in theme::DANGER red: {color:?}"
        );
        assert!(
            !dashed,
            "a Removed edge renders solid, replacing the current dashed red outline/edge"
        );
        close(width, theme::scale(2.2, zoom), 1e-4, "a marked edge is thicker than normal (scale(2.2, zoom))");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[gpui::test]
    fn red_diff_changed_edge_is_solid_warn_and_thick_via_repinned_pin(cx: &mut gpui::TestAppContext) {
        let (root, view, mut visual, a, b, c) = red_diff_store(cx, "changed-edge");
        let repinned = deccy::diff::NodeChange {
            id: c.clone(),
            from: "1a2b3c4d".repeat(8),
            to: "5e6f7a8b".repeat(8),
            fields: Vec::new(),
            prose: None,
            claims: Vec::new(),
            pins: vec![deccy::diff::PinChange::Repinned {
                end: deccy::diff::End::Head,
                id: b.clone(),
                from: "1a2b3c4d".repeat(8),
                to: "5e6f7a8b".repeat(8),
            }],
        };
        red_set_diff(
            &mut visual,
            &view,
            Some(red_result(&[(&c, crate::diff_engine::Mark::Changed)], vec![repinned])),
        );
        let (color, width, dashed, zoom) = red_drawn_edge(&mut visual, &view, &c, &b);
        assert!(
            red_rgb_matches(color, *theme::WARN),
            "an edge whose head pin was repinned renders in theme::WARN amber (\"changed\"): {color:?}"
        );
        assert!(!dashed, "a Changed-marked edge renders solid, never dashed");
        close(width, theme::scale(2.2, zoom), 1e-4, "a marked edge is thicker than normal (scale(2.2, zoom))");

        // The tail edge through the same Changed connector is unmarked: slate.
        let (color, width, _dashed, _zoom) = red_drawn_edge(&mut visual, &view, &a, &c);
        assert!(
            red_rgb_matches(color, *theme::EDGE),
            "a Changed connector endpoint alone leaves its other edge unmarked slate: {color:?}"
        );
        close(width, theme::scale(1.4, zoom), 1e-4, "an unmarked edge keeps the normal width");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[gpui::test]
    fn judge_diff_stale_cycle_edge_keeps_danger_under_overlay(cx: &mut gpui::TestAppContext) {
        let (root, view, mut visual, a, b, _c) = red_diff_store(cx, "judge-stale-cycle");
        // Two connectors pinning each other with zero digests: the single drawn
        // edge p -> q is both cyclic (deccy cycle steps p->q and q->p) and stale.
        // The extra decision pins (premise `a` in p's tail, conclusion `b` in
        // q's head) put p -> q on the drawn decision link a -> p -> q -> b:
        // diff mode respects expansion now, and the store expands every root,
        // so a connector-only cycle with no decision endpoint would not be
        // laid out at all. The p <-> q pins keep the cycle itself intact.
        let p = "w".repeat(32);
        let q = "v".repeat(32);
        let zero = "0".repeat(64);
        let pin = |target: &str| format!("{{\"at\":\"{zero}\",\"id\":\"{target}\"}}");
        for (id, title, head, tail) in [
            (p.as_str(), "P", pin(&q), format!("{},{}", pin(&q), pin(&a))),
            (q.as_str(), "Q", pin(&b), pin(&p)),
        ] {
            let body = format!("{{\"claims\":{{}},\"id\":\"{id}\",\"kind\":\"connector\",\"rationale\":null,\"title\":\"{title}\",\"type\":\"review-criteria\",\"head\":[{head}],\"tail\":[{tail}]}}\n");
            std::fs::write(root.join(".deccy/nodes").join(format!("{id}.json")), body)
                .expect("write cycle connector");
        }
        visual.update(|_, app| {
            view.update(app, |view, cx| view.reload(cx));
        });
        red_draw(&mut visual);
        red_draw(&mut visual);

        // No outside-diff control needed: the premise is that under an answered
        // overlay with no diff mark, only the amber stale tint
        // is suppressed; the cycle fallback colour must remain (plan clause 6).
        red_set_diff(&mut visual, &view, Some(red_result(&[], vec![])));
        let (color, ..) = red_drawn_edge(&mut visual, &view, &p, &q);
        assert!(
            red_rgb_matches(color, *theme::DANGER),
            "under the overlay a stale+cycle edge keeps its DANGER cycle colour, not slate: {color:?}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// The real-card face: from the node lookup to the HoverCard wrap, i.e. what is
    /// painted on the card itself (the popover content after it may keep its text).
    fn red_card_face_source() -> String {
        let pane = stage3_pane_source();
        let real = stage3_real_card_source(&pane);
        let hover_at = real
            .find("HoverCard::new(")
            .expect("real cards wrapped in a HoverCard");
        real[..hover_at].to_string()
    }

    #[test]
    fn red_diff_card_faces_have_no_chips_or_kind_glyphs() {
        let face = red_card_face_source();
        // Control: short id + title remain the card face.
        assert!(face.contains("node.short"), "the card face keeps the short id: {face:?}");
        assert!(face.contains("node.title"), "the card face keeps the title: {face:?}");
        assert!(
            !face.contains("card_chips("),
            "no diff/warning chips are built for the card face: {face:?}"
        );
        assert!(
            !face.contains("Tag::custom("),
            "no chip Tag is painted on the card face: {face:?}"
        );
        assert!(
            !face.contains('\u{25cf}') && !face.contains('\u{25c7}') && !face.contains("let glyph"),
            "no kind glyph (\u{25cf}/\u{25c7}) is painted on the card face: {face:?}"
        );
    }

    #[test]
    fn red_diff_warn_card_border_is_suppressed_under_answered_overlay() {
        let face = red_card_face_source();
        let warn_at = face
            .find("border_color(*theme::WARN)")
            .expect("the stale/drift WARN card border outside diff mode");
        // The gate on that border must consult the answered diff overlay in the
        // stretch of code that sets it up (its own block or a flag just above it).
        let mut lo = warn_at.saturating_sub(1200);
        while lo < warn_at && !face.is_char_boundary(lo) {
            lo += 1;
        }
        let window = &face[lo..warn_at];
        assert!(
            stage_b_contains_any(
                window,
                &[
                    "view.diff",
                    "diff_overlay",
                    "overlay_active",
                    "overlay_answered",
                    "diff_answered",
                    "answered_overlay",
                    "diff_overlay_active",
                ]
            ),
            "the WARN card border must be suppressed while an answered diff overlay is displayed \
             (amber means exclusively \"changed\" in diff view); its gate shows no diff-overlay \
             check: {window:?}"
        );
    }

    /// The canvas-draws computation in `render_pane`: edge loop + ghost/ring loop.
    fn red_canvas_region() -> String {
        let pane = stage3_pane_source();
        let start = pane.find("let mut edges").expect("canvas edge loop");
        let end = pane
            .find("let canvas = canvas(")
            .expect("canvas assembly");
        pane[start..end].to_string()
    }

    fn red_window_around(haystack: &str, needle: &str, before: usize, after: usize) -> String {
        let at = haystack
            .find(needle)
            .unwrap_or_else(|| panic!("{needle:?} in canvas computation: {haystack:?}"));
        let mut lo = at.saturating_sub(before);
        while lo < at && !haystack.is_char_boundary(lo) {
            lo += 1;
        }
        let mut hi = (at + needle.len() + after).min(haystack.len());
        while hi > at && !haystack.is_char_boundary(hi) {
            hi -= 1;
        }
        haystack[lo..hi].to_string()
    }

    #[test]
    fn red_diff_card_rings_are_solid_mark_coloured_canvas_outlines() {
        let region = red_canvas_region();
        // Either an inline mark match in the canvas computation, or the canvas
        // calling a `ring_color(mark)` helper (in this module) that maps the
        // mark there, draws each ring in its mark colour.
        let helper = |mark: &str, colour: &str| -> bool {
            if region.contains(mark) {
                let window = red_window_around(&region, mark, 350, 400);
                if window.contains(colour)
                    && !(mark == "Mark::Changed" && window.contains("theme::ACCENT"))
                {
                    return true;
                }
            }
            if region.contains("ring_color(") {
                let production = stage_b_production();
                if let Some(body) = production
                    .find("fn ring_color(")
                    .map(|at| &production[at..])
                {
                    let body = &body[..body.find("\nfn ").unwrap_or(body.len())];
                    if body.contains(mark) && body.contains(colour) {
                        return true;
                    }
                }
            }
            false
        };
        for (mark, colour) in [
            ("Mark::Added", "theme::OK"),
            ("Mark::Changed", "theme::WARN"),
            ("Mark::Removed", "theme::DANGER"),
        ] {
            assert!(
                helper(mark, colour),
                "the canvas must draw a {mark} card ring in {colour}: {region:?}"
            );
        }

        // Solid, not dashed: rings are painted through their own path (a rings
        // loop, or a per-draw dashed flag), never the unconditional ghost dash.
        let production = stage_b_production();
        let paint = stage_b_fn_body(&production, "fn paint_canvas(");
        assert!(
            paint.contains("ring") || paint.contains("ghost.dashed") || paint.contains("draw.dashed"),
            "paint_canvas must paint card rings solid through a non-dashed path: {paint:?}"
        );
    }

    #[test]
    fn red_diff_unmarked_cards_get_no_ring_guard() {
        let region = red_canvas_region();
        assert!(
            stage_b_contains_any(
                &region,
                &[
                    "if let Some",
                    "match diff_mark",
                    "match mark",
                    "let Some(mark)",
                    "ring_color(",
                ]
            ),
            "card rings must be pushed only for a marked card (an Option/mark guard in the \
             canvas computation); unmarked cards get no ring: {region:?}"
        );
    }

    // ---------------------------------------------------------------------------------------
    // Stage B1: multi-node graph selection through real card presses.

    /// Real left-presses on cards: plain replaces the selection and can start a drag;
    /// platform-modifier toggles an extra without starting a drag even in flow layout;
    /// shift-click extends from the anchor without starting a drag; a blank-canvas
    /// click clears primary and extras.
    #[gpui::test]
    fn stage_b1_modifier_clicks_toggle_and_extend_without_starting_a_drag(
        cx: &mut gpui::TestAppContext,
    ) {
        use gpui::Modifiers;

        let (root, view, mut visual) = stage4_two_card_store(cx);
        let a = "z".repeat(32);
        let b = "y".repeat(32);
        visual.update(|window, app| {
            window.draw(app).clear(app);
            window.draw(app).clear(app);
        });
        visual.run_until_parked();

        // Plain click selects only a and still starts a card drag (flow mode).
        let at_a = stage4_card_centre(&mut visual, &view, &a);
        visual.simulate_mouse_down(at_a, MouseButton::Left, Default::default());
        let (selected, ids, drag) = visual.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                (
                    view.selected.clone(),
                    view.selected_ids(),
                    view.card_drag.as_ref().map(|drag| drag.id.clone()),
                )
            })
        });
        assert_eq!(selected.as_deref(), Some(a.as_str()));
        assert_eq!(ids, vec![a.clone()]);
        assert_eq!(drag.as_deref(), Some(a.as_str()), "plain press still starts a flow drag");
        visual.simulate_mouse_up(at_a, MouseButton::Left, Default::default());

        // Platform-modifier click on b toggles it in, makes it primary, keeps a as
        // an extra, and never starts a card drag. A click may be decided on release
        // now that the same press can start a marquee drag, so assert the result after
        // the click completes while still checking the press starts no drag/pan.
        let platform = Modifiers { platform: true, ..Default::default() };
        let at_b = stage4_card_centre(&mut visual, &view, &b);
        visual.simulate_mouse_down(at_b, MouseButton::Left, platform);
        let (drag, panning, positions) = visual.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                (
                    view.card_drag.as_ref().map(|drag| drag.id.clone()),
                    view.drag.is_some(),
                    view.positions.contains_key(&b),
                )
            })
        });
        assert_eq!(drag, None, "platform-click must not begin a card drag");
        assert!(!panning, "platform-click on a card must not begin a canvas pan");
        assert!(!positions, "platform-click must not move the card");
        visual.simulate_mouse_up(at_b, MouseButton::Left, platform);
        let (selected, ids, drag) = visual.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                (
                    view.selected.clone(),
                    view.selected_ids(),
                    view.card_drag.as_ref().map(|drag| drag.id.clone()),
                )
            })
        });
        assert_eq!(selected.as_deref(), Some(b.as_str()), "added node becomes primary");
        assert_eq!(ids, vec![b.clone(), a.clone()], "selected ids follow store order");
        assert_eq!(drag, None, "platform-click must not leave a card drag");

        // Platform-click on the extra removes it without changing the primary.
        visual.simulate_mouse_down(at_a, MouseButton::Left, platform);
        let (drag, panning) = visual.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                (
                    view.card_drag.as_ref().map(|drag| drag.id.clone()),
                    view.drag.is_some(),
                )
            })
        });
        assert_eq!(drag, None, "platform press on an extra must not begin a drag");
        assert!(!panning, "platform press on an extra must not begin a pan");
        visual.simulate_mouse_up(at_a, MouseButton::Left, platform);
        let (selected, ids, drag) = visual.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                (
                    view.selected.clone(),
                    view.selected_ids(),
                    view.card_drag.as_ref().map(|drag| drag.id.clone()),
                )
            })
        });
        assert_eq!(selected.as_deref(), Some(b.as_str()));
        assert_eq!(ids, vec![b.clone()]);
        assert_eq!(drag, None);

        // Plain click on b resets selection to b and anchors there; shift-click on a
        // extends through visible store order, makes a primary, and never drags.
        visual.simulate_mouse_down(at_b, MouseButton::Left, Default::default());
        visual.simulate_mouse_up(at_b, MouseButton::Left, Default::default());
        let shift = Modifiers { shift: true, ..Default::default() };
        visual.simulate_mouse_down(at_a, MouseButton::Left, shift);
        let (selected, ids, drag) = visual.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                (
                    view.selected.clone(),
                    view.selected_ids(),
                    view.card_drag.as_ref().map(|drag| drag.id.clone()),
                )
            })
        });
        assert_eq!(selected.as_deref(), Some(a.as_str()), "shift-click click becomes primary");
        assert_eq!(ids, vec![b.clone(), a.clone()], "range over visible store order");
        assert_eq!(drag, None, "shift-click must not begin a card drag");
        visual.simulate_mouse_up(at_a, MouseButton::Left, shift);

        // A blank-canvas click (press+release with no card) clears primary and extras.
        let pane = visual.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                view.graph_pane_bounds.expect("pane bounds measured")
            })
        });
        // Bottom-left is clear of the cards and of the right rail that opens while
        // a selection exists (the rail is an overlay on the right side).
        let blank = point(
            pane.origin.x + px(20.),
            pane.origin.y + pane.size.height - px(20.),
        );
        visual.simulate_mouse_down(blank, MouseButton::Left, Default::default());
        visual.simulate_mouse_up(blank, MouseButton::Left, Default::default());
        let (selected, ids) = visual.update(|_, app| {
            view.read_with(app, |view: &AppView, _| (view.selected.clone(), view.selected_ids()))
        });
        assert_eq!(selected, None, "blank-canvas click clears primary");
        assert!(ids.is_empty(), "blank-canvas click clears extras");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Stage B1 visual/caching source contract: every selected card (primary or extra)
    /// gets the ACCENT ring via `is_selected`, and the highlight/edge neighbourhood and
    /// CanvasCacheKey both read the full selection, not just `view.selected`.
    #[test]
    fn stage_b1_selected_cards_and_canvas_cache_include_extras() {
        let pane = stage3_pane_source();
        let real = stage3_real_card_source(&pane);
        let selected_at = real
            .find("view.is_selected(")
            .expect("card selection ring must use view.is_selected(card id) so extras get the ring");
        let accent_at = selected_at
            + real[selected_at..]
                .find("border_color(*theme::ACCENT)")
                .expect("ACCENT selection border");
        let badges_at = real.find("card_badges(node)").expect("badges call");
        assert!(
            selected_at < accent_at && accent_at < badges_at,
            "the ACCENT ring must be set before badge tinting: selected {selected_at}, \
             accent {accent_at}, badges {badges_at}"
        );

        let highlighted_at = pane
            .find("let highlighted =")
            .expect("canvas edge highlight set in render_pane");
        let highlighted_end = pane[highlighted_at..]
            .find("let arrow_size")
            .map(|offset| highlighted_at + offset)
            .expect("end of highlighted neighbourhood computation");
        let highlighted = &pane[highlighted_at..highlighted_end];
        assert!(
            highlighted.contains("selected_ids(")
                || highlighted.contains("selection_ids(")
                || highlighted.contains("selected_neighbourhood(")
                || highlighted.contains("all_selected"),
            "canvas edge highlights must union every selected node's neighbourhood, \
             not only view.selected: {highlighted:?}"
        );

        let production = stage_b_production();
        let key = stage4_brace_block(&production, "struct CanvasCacheKey");
        assert!(
            key.contains("selected_ids")
                || key.contains("selected_extras")
                || key.contains("extras")
                || key.contains("selection:"),
            "CanvasCacheKey must include the full selection (extras), not only primary: {key:?}"
        );
    }

    /// Stage B1 behavioural cache contract: changing only the extras while the primary
    /// stays the same must still miss `CanvasCacheKey` and recompute the canvas draws.
    #[gpui::test]
    fn stage_b1_canvas_cache_recomputes_when_extras_change_under_same_primary(
        cx: &mut gpui::TestAppContext,
    ) {
        let (root, view, mut visual) = stage4_two_card_store(cx);
        let a = "z".repeat(32);
        let b = "y".repeat(32);
        let draw = |visual: &mut gpui::VisualTestContext| {
            visual.update(|window, app| {
                window.draw(app).clear(app);
            });
            visual.run_until_parked();
        };
        let cached = |visual: &mut gpui::VisualTestContext,
                      view: &gpui::Entity<AppView>| {
            visual.update(|_, app| {
                view.read_with(app, |view: &AppView, _| {
                    view.canvas_draws_cache
                        .as_ref()
                        .map(|(_key, draws)| Arc::as_ptr(draws) as usize)
                        .expect("render_pane must store canvas draws in the cache")
                })
            })
        };

        // Plain a selects only a.
        visual.update(|_, app| {
            view.update(app, |view, cx| view.select(a.clone(), cx));
        });
        draw(&mut visual);
        let only_a = cached(&mut visual, &view);

        // Platform-style toggle b makes b primary with a as an extra.
        visual.update(|_, app| {
            view.update(app, |view, cx| view.select_toggle(b.clone(), cx));
        });
        draw(&mut visual);
        let with_extra = cached(&mut visual, &view);
        assert_ne!(with_extra, only_a, "adding an extra must miss the cache");

        // Toggling a off removes the extra while b stays primary: `view.selected` is
        // unchanged, so only the full selection key can catch this change.
        visual.update(|_, app| {
            view.update(app, |view, cx| view.select_toggle(a.clone(), cx));
        });
        visual.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                assert_eq!(view.selected.as_deref(), Some(b.as_str()));
                assert_eq!(view.selected_ids(), vec![b.clone()]);
            });
        });
        draw(&mut visual);
        let without_extra = cached(&mut visual, &view);
        assert_ne!(
            without_extra, with_extra,
            "dropping an extra while the primary is unchanged must miss the cache"
        );

        // A repeat redraw with the same full selection reuses the cached draws.
        draw(&mut visual);
        assert_eq!(
            cached(&mut visual, &view),
            without_extra,
            "an unchanged selection must hit the cache again"
        );
        let _ = std::fs::remove_dir_all(&root);
    }
    // ---------------------------------------------------------------------------------------
    // Stage B2: platform-click + drag marquee selection (additive, working tree only).

    const MARQUEE_A: &str = "xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx";
    const MARQUEE_B: &str = "yyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyy";
    const MARQUEE_C: &str = "zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz";
    const MARQUEE_CONN: &str = "wwwwwwwwwwwwwwwwwwwwwwwwwwwwwwww";
    const MARQUEE_GHOST: &str = "qqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq";

    /// Flow-layout store with three decisions (`a`, `b`, `c` in store order), a connector
    /// between `a`/`b` and a dangling pin producing a ghost card. Decisions `a` and `b`
    /// carry rationale prose so a marquee primary change can be observed.
    fn stage_marquee_store<'a>(
        cx: &'a mut gpui::TestAppContext,
    ) -> (
        std::path::PathBuf,
        gpui::Entity<AppView>,
        &'a mut gpui::VisualTestContext,
    ) {
        use std::cell::RefCell;
        use std::rc::Rc;

        cx.update(|cx| {
            gpui::init(cx);
            gpui::component::init(cx);
            crate::theme::install(cx);
        });
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |duration| duration.as_nanos());
        let root = std::env::temp_dir().join(format!(
            "deccy-stage-marquee-{}-{unique}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join(".deccy/nodes")).expect("nodes dir");
        std::fs::create_dir_all(root.join(".deccy/rationale")).expect("rationale dir");
        std::fs::write(root.join(".deccy/rationale/a.md"), b"why a\n").expect("rationale a");
        std::fs::write(root.join(".deccy/rationale/b.md"), b"why b\n").expect("rationale b");
        let decision = |id: &str, title: &str, rationale: Option<&str>| {
            let rationale = rationale
                .map(|pointer| format!("\"rationale/{pointer}\""))
                .unwrap_or_else(|| "null".to_string());
            format!(
                "{{\"claims\":{{}},\"id\":\"{id}\",\"kind\":\"decision\",\"rationale\":{rationale},\"title\":\"{title}\",\"type\":\"text\"}}\n"
            )
        };
        for (id, title, rationale) in [
            (MARQUEE_A, "marquee a", Some("a.md")),
            (MARQUEE_B, "marquee b", Some("b.md")),
            (MARQUEE_C, "marquee c", None),
        ] {
            std::fs::write(
                root.join(".deccy/nodes").join(format!("{id}.json")),
                decision(id, title, rationale),
            )
            .expect("write decision fixture");
        }
        let zero = "0".repeat(64);
        std::fs::write(
            root.join(".deccy/nodes").join(format!("{MARQUEE_CONN}.json")),
            format!(
                "{{\"claims\":{{}},\"id\":\"{MARQUEE_CONN}\",\"kind\":\"connector\",\"rationale\":null,\"title\":\"Check\",\"type\":\"non-contradiction\",\"head\":[{{\"at\":\"{zero}\",\"id\":\"{MARQUEE_A}\"}}],\"tail\":[{{\"at\":\"{zero}\",\"id\":\"{MARQUEE_GHOST}\"}},{{\"at\":\"{zero}\",\"id\":\"{MARQUEE_B}\"}}]}}\n"
            ),
        )
        .expect("write connector fixture");
        std::fs::write(root.join(".deccy/settings.json"), "{\"groupByType\":false}\n")
            .expect("settings fixture");

        let captured: Rc<RefCell<Option<gpui::Entity<AppView>>>> = Rc::new(RefCell::new(None));
        let capture = captured.clone();
        let store = root.clone();
        let (_, visual) = cx.add_window_view(|window, app| {
            let view = app.new(|cx| AppView::new(store, None, window, cx));
            *capture.borrow_mut() = Some(view.clone());
            gpui::component::Root::new(view, window, app)
        });
        stage_marquee_paint(visual);
        let view = captured.borrow().clone().expect("captured AppView");
        (root, view, visual)
    }

    fn stage_marquee_paint(visual: &mut gpui::VisualTestContext) {
        visual.update(|window, app| {
            window.draw(app).clear(app);
            window.draw(app).clear(app);
        });
        visual.run_until_parked();
    }

    /// Place every card at deterministic world coordinates and install a controlled
    /// viewport so hit-testing under zoom/pan is exercised precisely.
    fn stage_marquee_place(
        visual: &mut gpui::VisualTestContext,
        view: &gpui::Entity<AppView>,
        pan: (f32, f32),
        zoom: f32,
    ) {
        visual.update(|_, app| {
            view.update(app, |view, cx| {
                view.positions.clear();
                for (id, centre) in [
                    (MARQUEE_A, (140., 90.)),
                    (MARQUEE_B, (140., 220.)),
                    (MARQUEE_C, (140., 350.)),
                    (MARQUEE_CONN, (420., 220.)),
                    (MARQUEE_GHOST, (420., 90.)),
                ] {
                    view.positions.insert(id.to_string(), centre);
                }
                view.fit_pending = false;
                view.fit_hold = false;
                view.viewport = Viewport { pan, zoom };
                view.rebuild_layout();
                cx.notify();
            });
        });
        stage_marquee_paint(visual);
    }

    /// Card bounds in window coordinates under the current viewport and pane origin.
    fn stage_marquee_card_rect(
        visual: &mut gpui::VisualTestContext,
        view: &gpui::Entity<AppView>,
        id: &str,
    ) -> (f32, f32, f32, f32) {
        visual.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                let pane = view
                    .graph_pane_bounds
                    .expect("pane bounds measured before marquee drag");
                let card = view
                    .layout
                    .as_ref()
                    .and_then(|layout| layout.cards.iter().find(|card| card.id == id))
                    .unwrap_or_else(|| panic!("card {id:?} not laid out"));
                let rect = screen_rect(&card.rect, &view.viewport);
                (
                    f32::from(pane.origin.x) + rect.x,
                    f32::from(pane.origin.y) + rect.y,
                    rect.w,
                    rect.h,
                )
            })
        })
    }

    fn stage_marquee_platform() -> gpui::Modifiers {
        gpui::Modifiers {
            platform: true,
            ..Default::default()
        }
    }

    fn stage_marquee_down(visual: &mut gpui::VisualTestContext, at: (f32, f32)) {
        visual.simulate_mouse_down(
            point(px(at.0), px(at.1)),
            MouseButton::Left,
            stage_marquee_platform(),
        );
        visual.run_until_parked();
    }

    fn stage_marquee_move(visual: &mut gpui::VisualTestContext, at: (f32, f32)) {
        visual.simulate_mouse_move(
            point(px(at.0), px(at.1)),
            Some(MouseButton::Left),
            stage_marquee_platform(),
        );
        visual.run_until_parked();
    }

    fn stage_marquee_up(visual: &mut gpui::VisualTestContext, at: (f32, f32)) {
        visual.simulate_mouse_up(
            point(px(at.0), px(at.1)),
            MouseButton::Left,
            stage_marquee_platform(),
        );
        visual.run_until_parked();
    }

    fn stage_marquee_state(
        visual: &mut gpui::VisualTestContext,
        view: &gpui::Entity<AppView>,
    ) -> (Option<String>, Vec<String>, Option<String>, Option<String>, bool, bool) {
        visual.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                (
                    view.selected.clone(),
                    view.selected_ids(),
                    view.selection.anchor().map(str::to_string),
                    view.selection.primary().map(str::to_string),
                    view.card_drag.is_some(),
                    view.drag.is_some(),
                )
            })
        })
    }

    #[gpui::test]
    fn stage_b2_platform_marquee_unions_in_store_order_preserves_primary_anchor_and_clears_error(
        cx: &mut gpui::TestAppContext,
    ) {
        let (root, view, mut visual) = stage_marquee_store(cx);
        // Collapsed by default the conclusion a (b -> conn -> a) is hidden.
        visual.update(|_, app| {
            view.update(app, |view, cx| view.expand_all(cx));
        });
        let (a, b, c) = (
            MARQUEE_A.to_string(),
            MARQUEE_B.to_string(),
            MARQUEE_C.to_string(),
        );
        stage_marquee_place(&mut visual, &view, (20., 20.), 1.0);
        let (ghost_present, order) = visual.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                let model = view.model.as_ref().expect("fixture model");
                (model.ghosts.contains_key(MARQUEE_GHOST), model.order.clone())
            })
        });
        assert!(ghost_present, "premise: fixture has a ghost card");
        let order_pos = |id: &str| order.iter().position(|item| item == id).expect("id in order");
        assert!(
            order_pos(&a) < order_pos(&b) && order_pos(&b) < order_pos(&c),
            "premise: a, b, c are in store order: {order:?}"
        );

        // A stale composer error is cleared by a marquee selection like any other mutation.
        visual.update(|window, app| {
            view.update(app, |view, cx| {
                let note = cx.new(|cx| {
                    gpui::component::input::TextareaState::new(window, cx)
                });
                view.agent_composer = Some(crate::view::AgentComposer {
                    note,
                    error: Some("stale composer error".into()),
                    _sub: None,
                });
                cx.notify();
            });
        });
        view.read_with(&*visual, |view: &AppView, _| {
            assert!(view.agent_composer_error().is_some());
        });

        // Case 1: empty selection. Marquee from empty canvas over b and c adds both; the
        // first added id in stable store order becomes primary and anchor, and prose loads.
        let pan_before = view.read_with(&*visual, |view: &AppView, _| view.viewport.pan);
        let rect_b = stage_marquee_card_rect(&mut visual, &view, &b);
        let rect_c = stage_marquee_card_rect(&mut visual, &view, &c);
        let start = (rect_b.0.min(rect_c.0) - 5., rect_b.1.min(rect_c.1) - 5.);
        let end = (
            rect_b.0.max(rect_c.0) + rect_b.2.max(rect_c.2) + 5.,
            rect_b.1.max(rect_c.1) + rect_b.3.max(rect_c.3) + 5.,
        );
        stage_marquee_down(&mut visual, start);
        stage_marquee_move(&mut visual, end);
        let mid = stage_marquee_state(&mut visual, &view);
        assert!(!mid.4 && !mid.5, "marquee drag must begin no card drag and no pan: {mid:?}");
        view.read_with(&*visual, |view: &AppView, _| {
            assert_eq!(view.viewport.pan, pan_before, "marquee drag must not pan the viewport");
            assert_eq!(
                view.positions.get(&b).copied(),
                Some((140., 220.)),
                "marquee drag from canvas must not move cards"
            );
        });
        stage_marquee_up(&mut visual, end);
        stage_marquee_paint(&mut visual);
        let (selected, ids, anchor, primary, card_drag, pan_drag) =
            stage_marquee_state(&mut visual, &view);
        assert_eq!(
            ids,
            vec![b.clone(), c.clone()],
            "marquee must add every intersecting node in stable store order"
        );
        assert_eq!(primary.as_deref(), Some(b.as_str()), "first added in store order is primary");
        assert_eq!(anchor.as_deref(), Some(b.as_str()), "empty selection sets the anchor too");
        assert_eq!(selected.as_deref(), Some(b.as_str()));
        assert!(!card_drag && !pan_drag, "no drag state may survive the marquee release");
        view.read_with(&*visual, |view: &AppView, _| {
            assert_eq!(view.viewport.pan, pan_before, "marquee release must not pan the viewport");
            assert!(
                view.prose.as_deref() == Some("why b\n"),
                "a marquee primary change must refresh prose to the new primary: {:?}",
                view.prose
            );
            assert!(
                view.agent_composer_error().is_none(),
                "marquee selection must clear a stale composer error: {:?}",
                view.agent_composer_error()
            );
        });

        // Case 2: existing selection. Select a then toggle b (primary b, extra a, anchor a);
        // a marquee starting over card c unions c without moving the primary/anchor.
        visual.update(|_, app| {
            view.update(app, |view, cx| {
                view.select(a.clone(), cx);
                view.select_toggle(b.clone(), cx);
                cx.notify();
            });
        });
        stage_marquee_paint(&mut visual);
        let (_, ids_before, anchor_before, primary_before, ..) =
            stage_marquee_state(&mut visual, &view);
        assert_eq!(ids_before, vec![a.clone(), b.clone()]);
        assert_eq!(primary_before.as_deref(), Some(b.as_str()));
        assert_eq!(anchor_before.as_deref(), Some(a.as_str()));

        let pan_before = view.read_with(&*visual, |view: &AppView, _| view.viewport.pan);
        let rect_c = stage_marquee_card_rect(&mut visual, &view, &c);
        let start = (rect_c.0 + 12., rect_c.1 + 12.);
        let end = (rect_c.0 + rect_c.2 - 12., rect_c.1 + rect_c.3 - 12.);
        stage_marquee_down(&mut visual, start);
        stage_marquee_move(&mut visual, end);
        let mid = stage_marquee_state(&mut visual, &view);
        assert!(!mid.4 && !mid.5, "marquee starting on a card must not start card drag/pan");
        stage_marquee_up(&mut visual, end);
        stage_marquee_paint(&mut visual);
        let (selected, ids, anchor, primary, card_drag, pan_drag) =
            stage_marquee_state(&mut visual, &view);
        assert_eq!(
            ids,
            vec![a.clone(), b.clone(), c.clone()],
            "marquee must union with the existing selection in stable store order"
        );
        assert_eq!(primary.as_deref(), Some(b.as_str()), "existing primary must be preserved");
        assert_eq!(selected.as_deref(), Some(b.as_str()));
        assert_eq!(anchor.as_deref(), Some(a.as_str()), "existing anchor must be preserved");
        assert!(!card_drag && !pan_drag, "no drag state may survive the marquee release");
        view.read_with(&*visual, |view: &AppView, _| {
            assert_eq!(view.viewport.pan, pan_before, "marquee from a card must not pan");
            assert_eq!(
                view.positions.get(&b).copied(),
                Some((140., 220.)),
                "marquee starting on a card must not move it"
            );
            assert_eq!(
                view.positions.get(&c).copied(),
                Some((140., 350.)),
                "marquee starting on card c must not move card c"
            );
        });

        // Case 3: a platform-drag starting on a selected card must not toggle it off while
        // dragging: the existing selection stays selected during the drag and after release.
        visual.update(|_, app| {
            view.update(app, |view, cx| {
                view.select(b.clone(), cx);
                cx.notify();
            });
        });
        stage_marquee_paint(&mut visual);
        let rect_b = stage_marquee_card_rect(&mut visual, &view, &b);
        let start = (rect_b.0 + rect_b.2 * 0.5, rect_b.1 + rect_b.3 * 0.5);
        let end = (rect_b.0 + rect_b.2 - 8., rect_b.1 + rect_b.3 - 8.);
        stage_marquee_down(&mut visual, start);
        stage_marquee_move(&mut visual, end);
        view.read_with(&*visual, |view: &AppView, _| {
            assert!(
                view.is_selected(&b),
                "a marquee drag starting on a selected card must not toggle it off mid-drag"
            );
        });
        stage_marquee_up(&mut visual, end);
        stage_marquee_paint(&mut visual);
        let (_, ids, anchor, primary, ..) = stage_marquee_state(&mut visual, &view);
        assert_eq!(ids, vec![b.clone()], "marquee starting on a selected card preserves it");
        assert_eq!(primary.as_deref(), Some(b.as_str()));
        assert_eq!(anchor.as_deref(), Some(b.as_str()));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[gpui::test]
    fn stage_b2_marquee_excludes_ghosts_and_hidden_connectors_under_zoom_and_pan(
        cx: &mut gpui::TestAppContext,
    ) {
        let (root, view, mut visual) = stage_marquee_store(cx);
        // Expand so the ghost leaf (via a) is laid out under a visible expanded
        // decision, as this test's ghost premise requires.
        visual.update(|_, app| {
            view.update(app, |view, cx| view.expand_all(cx));
        });
        let (a, b, c) = (
            MARQUEE_A.to_string(),
            MARQUEE_B.to_string(),
            MARQUEE_C.to_string(),
        );
        // Hide the connector first, then place cards under a zoomed, panned viewport.
        visual.update(|_, app| {
            view.update(app, |view, cx| {
                view.hide_connectors = true;
                view.settings.hide_evaluation = true;
                view.rebuild_layout();
                cx.notify();
            });
        });
        stage_marquee_place(&mut visual, &view, (30., 25.), 1.25);
        let (hidden, ghost_card) = visual.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                let cards = view.layout.as_ref().expect("layout").cards.clone();
                (
                    view.hide_connectors,
                    cards.iter().any(|card| card.id == MARQUEE_GHOST && card.ghost),
                )
            })
        });
        assert!(hidden, "premise: connectors hidden");
        assert!(ghost_card, "premise: ghost card still laid out");
        let order = view.read_with(&*visual, |view: &AppView, _| view.visible_order());
        assert!(
            !order.iter().any(|id| id == MARQUEE_CONN),
            "premise: hidden connector is not in the visible order: {order:?}"
        );

        // A box covering a real card plus the ghost selects only the real card.
        let rect_a = stage_marquee_card_rect(&mut visual, &view, &a);
        let rect_ghost = stage_marquee_card_rect(&mut visual, &view, MARQUEE_GHOST);
        let pan_before = view.read_with(&*visual, |view: &AppView, _| view.viewport.pan);
        let start = (
            rect_a.0.min(rect_ghost.0) - 5.,
            rect_a.1.min(rect_ghost.1) - 5.,
        );
        let end = (
            rect_a.0.max(rect_ghost.0) + rect_a.2.max(rect_ghost.2) + 5.,
            rect_a.1.max(rect_ghost.1) + rect_a.3.max(rect_ghost.3) + 5.,
        );
        stage_marquee_down(&mut visual, start);
        stage_marquee_move(&mut visual, end);
        stage_marquee_up(&mut visual, end);
        stage_marquee_paint(&mut visual);
        let (selected, ids, anchor, primary, card_drag, pan_drag) =
            stage_marquee_state(&mut visual, &view);
        assert_eq!(ids, vec![a.clone()], "ghost card must never be selected: {ids:?}");
        assert_eq!(selected.as_deref(), Some(a.as_str()));
        assert_eq!(primary.as_deref(), Some(a.as_str()));
        assert_eq!(anchor.as_deref(), Some(a.as_str()));
        assert!(!card_drag && !pan_drag, "marquee under zoom/pan starts no drag or pan");
        view.read_with(&*visual, |view: &AppView, _| {
            assert_eq!(view.viewport.pan, pan_before, "marquee must not pan under zoom/pan");
            assert!(!view.is_selected(MARQUEE_GHOST));
            assert!(!view.is_selected(MARQUEE_CONN));
        });

        // A box over only the ghost adds nothing at all.
        visual.update(|_, app| {
            view.update(app, |view, cx| {
                view.clear_selection(cx);
                cx.notify();
            });
        });
        stage_marquee_paint(&mut visual);
        let rect_ghost = stage_marquee_card_rect(&mut visual, &view, MARQUEE_GHOST);
        let start = (rect_ghost.0 + 8., rect_ghost.1 + 8.);
        let end = (
            rect_ghost.0 + rect_ghost.2 - 8.,
            rect_ghost.1 + rect_ghost.3 - 8.,
        );
        stage_marquee_down(&mut visual, start);
        stage_marquee_move(&mut visual, end);
        stage_marquee_up(&mut visual, end);
        stage_marquee_paint(&mut visual);
        let (_, ids, ..) = stage_marquee_state(&mut visual, &view);
        assert!(ids.is_empty(), "marquee over only a ghost must select nothing: {ids:?}");

        // Under the same zoom/pan, a box around a real card selects exactly that card
        // (proving endpoint/window conversion accounts for viewport scale and offset).
        let rect_b = stage_marquee_card_rect(&mut visual, &view, &b);
        let start = (rect_b.0 + 10., rect_b.1 + 10.);
        let end = (rect_b.0 + rect_b.2 - 10., rect_b.1 + rect_b.3 - 10.);
        stage_marquee_down(&mut visual, start);
        stage_marquee_move(&mut visual, end);
        stage_marquee_up(&mut visual, end);
        stage_marquee_paint(&mut visual);
        let (selected, ids, anchor, primary, ..) = stage_marquee_state(&mut visual, &view);
        assert_eq!(ids, vec![b.clone()], "zoomed/panned hit testing must pick only b");
        assert_eq!(selected.as_deref(), Some(b.as_str()));
        assert_eq!(primary.as_deref(), Some(b.as_str()));
        assert_eq!(anchor.as_deref(), Some(b.as_str()));

        // Starting on card c and dragging across blank space out of it still selects c.
        visual.update(|_, app| {
            view.update(app, |view, cx| {
                view.clear_selection(cx);
                cx.notify();
            });
        });
        stage_marquee_paint(&mut visual);
        let rect_c = stage_marquee_card_rect(&mut visual, &view, &c);
        let start = (rect_c.0 + rect_c.2 * 0.5, rect_c.1 + rect_c.3 * 0.5);
        let end = (rect_c.0 + rect_c.2 + 4., rect_c.1 + rect_c.3 + 4.);
        stage_marquee_down(&mut visual, start);
        stage_marquee_move(&mut visual, end);
        stage_marquee_up(&mut visual, end);
        stage_marquee_paint(&mut visual);
        let (_, ids, ..) = stage_marquee_state(&mut visual, &view);
        assert_eq!(ids, vec![c.clone()], "marquee starting on c must add c");

        // A reversed marquee (bottom-right to top-left endpoints) normalizes its rectangle.
        visual.update(|_, app| {
            view.update(app, |view, cx| {
                view.clear_selection(cx);
                cx.notify();
            });
        });
        stage_marquee_paint(&mut visual);
        let rect_b = stage_marquee_card_rect(&mut visual, &view, &b);
        let start = (rect_b.0 + rect_b.2 + 5., rect_b.1 + rect_b.3 + 5.);
        let end = (rect_b.0 - 5., rect_b.1 - 5.);
        stage_marquee_down(&mut visual, start);
        stage_marquee_move(&mut visual, end);
        stage_marquee_up(&mut visual, end);
        stage_marquee_paint(&mut visual);
        let (_, ids, ..) = stage_marquee_state(&mut visual, &view);
        assert_eq!(ids, vec![b.clone()], "reverse-direction marquee must normalize its rect");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[gpui::test]
    fn stage_b2_platform_click_empty_canvas_is_noop_and_click_threshold_is_consistent(
        cx: &mut gpui::TestAppContext,
    ) {
        let (root, view, mut visual) = stage_marquee_store(cx);
        let (b, c) = (MARQUEE_B.to_string(), MARQUEE_C.to_string());
        stage_marquee_place(&mut visual, &view, (20., 20.), 1.0);
        visual.update(|_, app| {
            view.update(app, |view, cx| {
                view.select(b.clone(), cx);
                cx.notify();
            });
        });
        stage_marquee_paint(&mut visual);
        let pan_before = view.read_with(&*visual, |view: &AppView, _| view.viewport.pan);

        // Platform-click on empty canvas is a no-op: it must not clear the selection
        // (panel clicks still clear selection through their own path) and must not pan.
        let blank = visual.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                let pane = view.graph_pane_bounds.expect("pane bounds measured");
                (
                    f32::from(pane.origin.x) + 8.,
                    f32::from(pane.origin.y) + f32::from(pane.size.height) - 8.,
                )
            })
        });
        stage_marquee_down(&mut visual, blank);
        stage_marquee_up(&mut visual, blank);
        stage_marquee_paint(&mut visual);
        let (selected, ids, ..) = stage_marquee_state(&mut visual, &view);
        assert_eq!(selected.as_deref(), Some(b.as_str()), "platform empty-click keeps selection");
        assert_eq!(ids, vec![b.clone()]);
        view.read_with(&*visual, |view: &AppView, _| {
            assert_eq!(view.viewport.pan, pan_before, "platform empty-click must not pan");
        });

        // A platform click with <=4px movement on an unselected card still toggles it in.
        let rect_c = stage_marquee_card_rect(&mut visual, &view, &c);
        let down_at = (rect_c.0 + rect_c.2 * 0.5, rect_c.1 + rect_c.3 * 0.5);
        let move_at = (down_at.0 + 3., down_at.1);
        stage_marquee_down(&mut visual, down_at);
        stage_marquee_move(&mut visual, move_at);
        stage_marquee_up(&mut visual, move_at);
        stage_marquee_paint(&mut visual);
        let (selected, ids, ..) = stage_marquee_state(&mut visual, &view);
        assert_eq!(ids, vec![b.clone(), c.clone()], "<=4px platform click still toggles");
        assert_eq!(selected.as_deref(), Some(c.as_str()));

        // A 5px platform drag on a selected card is a marquee drag, not a toggle-off.
        visual.update(|_, app| {
            view.update(app, |view, cx| {
                view.select(c.clone(), cx);
                cx.notify();
            });
        });
        stage_marquee_paint(&mut visual);
        let rect_c = stage_marquee_card_rect(&mut visual, &view, &c);
        let down_at = (rect_c.0 + rect_c.2 * 0.5, rect_c.1 + rect_c.3 * 0.5);
        let move_at = (down_at.0 + 4., down_at.1 + 4.);
        stage_marquee_down(&mut visual, down_at);
        stage_marquee_move(&mut visual, move_at);
        stage_marquee_up(&mut visual, move_at);
        stage_marquee_paint(&mut visual);
        let (_, ids, anchor, primary, ..) = stage_marquee_state(&mut visual, &view);
        assert_eq!(ids, vec![c.clone()], ">4px platform drag preserves the selected card");
        assert_eq!(primary.as_deref(), Some(c.as_str()));
        assert_eq!(anchor.as_deref(), Some(c.as_str()));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[gpui::test]
    fn judge_b2_marquee_is_cleared_when_released_outside_the_pane(
        cx: &mut gpui::TestAppContext,
    ) {
        let (root, view, mut visual) = stage_marquee_store(cx);
        stage_marquee_place(&mut visual, &view, (20., 20.), 1.0);
        let pane = view.read_with(&*visual, |view: &AppView, _| {
            view.graph_pane_bounds.expect("pane bounds measured")
        });
        // Start a platform marquee on empty canvas and drag it, then release over the
        // toolbar above the pane (inside the window/root, outside the graph pane).
        let start = (f32::from(pane.origin.x) + 12., f32::from(pane.origin.y) + 12.);
        let end = (start.0 + 60., start.1 + 60.);
        stage_marquee_down(&mut visual, start);
        stage_marquee_move(&mut visual, end);
        view.read_with(&*visual, |view: &AppView, _| {
            assert!(view.marquee.is_some(), "premise: marquee is active while dragging");
        });
        let toolbar_release = (start.0, 5.0);
        stage_marquee_up(&mut visual, toolbar_release);
        stage_marquee_paint(&mut visual);
        view.read_with(&*visual, |view: &AppView, _| {
            assert!(
                view.marquee.is_none(),
                "releasing the marquee outside the graph pane must clear the in-progress marquee"
            );
        });
        let _ = std::fs::remove_dir_all(&root);
    }

    #[gpui::test]
    fn judge_b2_entering_diff_mode_cancels_an_in_progress_marquee(
        cx: &mut gpui::TestAppContext,
    ) {
        let (root, view, mut visual) = stage_marquee_store(cx);
        stage_marquee_place(&mut visual, &view, (20., 20.), 1.0);
        let rect_b = stage_marquee_card_rect(&mut visual, &view, MARQUEE_B);
        let rect_c = stage_marquee_card_rect(&mut visual, &view, MARQUEE_C);
        let start = (rect_b.0.min(rect_c.0) - 5., rect_b.1.min(rect_c.1) - 5.);
        let end = (
            rect_b.0.max(rect_c.0) + rect_b.2.max(rect_c.2) + 5.,
            rect_b.1.max(rect_c.1) + rect_b.3.max(rect_c.3) + 5.,
        );
        stage_marquee_down(&mut visual, start);
        stage_marquee_move(&mut visual, end);
        view.read_with(&*visual, |view: &AppView, _| {
            assert!(view.marquee.is_some(), "premise: marquee active before diff mode");
        });
        visual.update(|_, app| {
            view.update(app, |view, cx| view.toggle_diff(cx));
        });
        let active_after_diff = view.read_with(&*visual, |view: &AppView, _| {
            assert!(view.diff.is_some(), "premise: diff mode is active");
            view.marquee.is_some()
        });
        // Releasing after entering diff mode must not run a marquee selection.
        stage_marquee_up(&mut visual, end);
        stage_marquee_paint(&mut visual);
        view.read_with(&*visual, |view: &AppView, _| {
            let selected = view.selected_ids();
            assert!(
                selected.is_empty(),
                "a cancelled marquee must not select nodes after diff mode begins: {selected:?}"
            );
            assert!(
                !active_after_diff,
                "entering diff mode must cancel an in-progress marquee"
            );
        });
        let _ = std::fs::remove_dir_all(&root);
    }

    #[gpui::test]
    fn stage_b2_marquee_is_disabled_in_diff_mode(cx: &mut gpui::TestAppContext) {
        let (root, view, mut visual) = stage_marquee_store(cx);
        stage_marquee_place(&mut visual, &view, (320., 20.), 1.0);
        visual.update(|_, app| {
            view.update(app, |view, cx| {
                view.toggle_diff(cx);
                view.fit_pending = false;
                view.fit_hold = false;
                cx.notify();
            });
        });
        stage_marquee_paint(&mut visual);
        let is_diff = view.read_with(&*visual, |view: &AppView, _| view.diff.is_some());
        assert!(is_diff, "premise: diff mode is active");
        let before = stage_marquee_state(&mut visual, &view);
        assert!(before.1.is_empty(), "premise: no selection before diff marquee attempt");

        let rect_b = stage_marquee_card_rect(&mut visual, &view, MARQUEE_B);
        let rect_c = stage_marquee_card_rect(&mut visual, &view, MARQUEE_C);
        let start = (
            rect_b.0.min(rect_c.0) - 5.,
            rect_b.1.min(rect_c.1) - 5.,
        );
        let end = (
            rect_b.0.max(rect_c.0) + rect_b.2.max(rect_c.2) + 5.,
            rect_b.1.max(rect_c.1) + rect_b.3.max(rect_c.3) + 5.,
        );
        stage_marquee_down(&mut visual, start);
        stage_marquee_move(&mut visual, end);
        stage_marquee_up(&mut visual, end);
        stage_marquee_paint(&mut visual);
        let (_, ids, ..) = stage_marquee_state(&mut visual, &view);
        assert!(
            ids.is_empty(),
            "marquee multi-selection must be disabled in diff mode (got {ids:?})"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// The marquee state, overlay rendering, clear paths and pure helpers are wired.
    #[test]
    fn stage_b2_marquee_state_overlay_and_clear_paths_are_wired() {
        let view_src = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/src/view.rs"
        ))
        .expect("read view source");
        let view_production = view_src
            .split("\n#[cfg(test)]\nmod tests {")
            .next()
            .expect("view production");
        let app_view = stage4_brace_block(view_production, "pub struct AppView {");
        assert!(
            app_view.to_lowercase().contains("marquee"),
            "AppView must own an in-progress marquee state (e.g. `pub(crate) marquee: Option<Marquee>`): {app_view:?}"
        );
        let compact = stage_b_compact(view_production);
        assert!(
            compact.contains("marquee:None"),
            "AppView::new must initialise the marquee state to None: {compact:?}"
        );
        // Root-level press/out-release clears the marquee like card_drag so a release
        // outside the graph pane cannot leave a stale marquee.
        let anchor = view_production
            .find(".track_focus(&self.focus)")
            .expect("root focus anchor");
        let end = anchor
            + view_production[anchor..]
                .find(".child(panels::render_toolbar")
                .expect("toolbar child ends root handler chain");
        let root = &view_production[anchor..end];
        assert!(
            root.to_lowercase().contains("marquee"),
            "the root mouse handlers must clear a stale marquee on press/out-of-pane release: {root:?}"
        );
        assert!(
            root.contains("marquee = None")
                || root.contains("marquee.take()")
                || root.to_lowercase().contains("clear_marquee"),
            "the root mouse handlers must reset the marquee state: {root:?}"
        );
        let up_out_at = view_production
            .find(".on_mouse_up_out(")
            .expect("root on_mouse_up_out handler");
        let up_out = stage4_call_source(&view_production[up_out_at..], ".on_mouse_up_out(");
        assert!(
            up_out.to_lowercase().contains("marquee")
                && (up_out.contains("marquee = None")
                    || up_out.contains("marquee.take()")
                    || up_out.to_lowercase().contains("clear_marquee")),
            "an out-of-pane release must clear the marquee state: {up_out:?}"
        );

        let graph = stage_b_production();
        assert!(
            graph.contains("struct Marquee")
                || graph.contains("pub(crate) struct Marquee"),
            "graph_pane must define the marquee drag state struct (`Marquee`)"
        );
        assert!(
            graph.contains("marquee_rect("),
            "graph_pane must provide a pure marquee rectangle helper (`marquee_rect`)"
        );
        let selection_src = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/src/selection.rs"
        ))
        .expect("read selection source");
        let selection_production = selection_src
            .split("\n#[cfg(test)]\nmod tests {")
            .next()
            .expect("selection production");
        assert!(
            selection_production.contains("fn add_many("),
            "selection.rs must provide a pure additive-union helper (`Selection::add_many`)"
        );
        assert!(
            view_production.contains("add_many(") || graph.contains("add_many("),
            "the marquee finish path must union ids through Selection::add_many"
        );

        let pane = stage3_pane_source();
        let render_body = &pane[..pane.find("let pane_entity = cx.entity();").unwrap_or(pane.len())];
        let mut overlay_region = None;
        let mut cursor = render_body;
        while let Some(at) = cursor.find("marquee") {
            let lo = at.saturating_sub(350);
            let hi = (at + 700).min(cursor.len());
            let region = &cursor[lo..hi];
            if region.contains(".absolute()")
                && (region.contains(".border_") || region.contains(".bg("))
                && (region.contains(".left(") || region.contains(".top("))
                && (region.contains(".w(") || region.contains(".h("))
            {
                overlay_region = Some(region.to_string());
                break;
            }
            cursor = &cursor[at + 1..];
        }
        let region = overlay_region.unwrap_or_else(|| {
            panic!("render_pane must render the in-progress marquee overlay as an absolute visible rectangle while dragging: {render_body:?}")
        });
        assert!(!region.is_empty());
        let move_at = pane
            .find(".on_mouse_move(")
            .expect("surface on_mouse_move handler");
        let move_handler = stage4_call_source(&pane[move_at..], ".on_mouse_move(");
        assert!(
            move_handler.to_lowercase().contains("marquee")
                && (move_handler.contains("marquee = None")
                    || move_handler.contains("marquee.take()")
                    || move_handler.to_lowercase().contains("clear_marquee")
                    || move_handler.contains("pressed_button")),
            "the surface mouse move handler must update and cancel a stale marquee: {move_handler:?}"
        );
        let up_at = pane
            .find(".on_mouse_up(")
            .expect("surface on_mouse_up handler");
        let up_handler = stage4_call_source(&pane[up_at..], ".on_mouse_up(");
        assert!(
            up_handler.to_lowercase().contains("marquee")
                && (up_handler.contains("marquee = None")
                    || up_handler.contains("marquee.take()")
                    || up_handler.to_lowercase().contains("finish_marquee")),
            "the surface mouse up handler must finish/clear the marquee: {up_handler:?}"
        );
        let down_at = pane
            .rfind(".on_mouse_down(")
            .expect("surface on_mouse_down handler");
        let surface_down = stage4_call_source(&pane[down_at..], ".on_mouse_down(");
        assert!(
            surface_down.contains("modifiers.platform") || surface_down.contains("platform"),
            "the graph surface must start a marquee on platform-drag instead of panning: {surface_down:?}"
        );
    }

}
