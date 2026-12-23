//! Pure graph-viewport and pointer geometry for the Rune graph pane.
//!
//! Nothing here knows about Rune: the pane owns rendering and state, this module
//! owns the camera arithmetic the pane draws with. The
//! projection is `screen = world * zoom + pan`, with screen coordinates local
//! to the graph canvas.

use crate::layout::{EdgeFlags, Layout, Rect, ZoomToFit};

/// Upper bound for the wheel-zoom factor of one step, so a hostile delta can
/// never overflow the viewport arithmetic.
const MAX_ZOOM_FACTOR: f32 = 64.0;

/// The graph camera: a uniform scale and a translation.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Viewport {
    pub pan: (f32, f32),
    pub zoom: f32,
}

impl Default for Viewport {
    fn default() -> Self {
        Self::new()
    }
}

impl Viewport {
    pub fn new() -> Self {
        Self {
            pan: (0.0, 0.0),
            zoom: 1.0,
        }
    }

    /// World point to canvas-local screen point.
    pub fn screen(&self, world: (f32, f32)) -> (f32, f32) {
        (
            world.0 * self.zoom + self.pan.0,
            world.1 * self.zoom + self.pan.1,
        )
    }

    /// Canvas-local screen point back to world.
    #[allow(dead_code)] // the inverse half of the projection contract
    pub fn world(&self, screen: (f32, f32)) -> (f32, f32) {
        (
            (screen.0 - self.pan.0) / self.zoom,
            (screen.1 - self.pan.1) / self.zoom,
        )
    }

    pub fn pan_by(&mut self, dx: f32, dy: f32) {
        self.pan.0 += dx;
        self.pan.1 += dy;
    }

    /// Zoom by `factor` keeping the world point under `cursor` fixed.
    pub fn zoom_at(&mut self, cursor: (f32, f32), factor: f32, min_zoom: f32) {
        if !factor.is_finite() || factor <= 0.0 {
            return;
        }
        let old = self.zoom;
        let min_zoom = if min_zoom.is_finite() && min_zoom > 0.0 {
            min_zoom
        } else {
            0.0
        };
        if factor < 1.0 && old <= min_zoom {
            return;
        }
        let mut new = old * factor;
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
        if !pan.0.is_finite() || !pan.1.is_finite() {
            return;
        }
        self.pan = pan;
        self.zoom = new;
    }

    /// The raw pane-to-graph ratio that shows the whole graph.
    pub fn fit_zoom(bounds: &Rect, pane: (f32, f32)) -> f32 {
        let width = bounds.w.max(f32::EPSILON);
        let height = bounds.h.max(f32::EPSILON);
        let raw = (pane.0 / width).min(pane.1 / height);
        if raw.is_finite() && raw > 0.0 {
            raw
        } else {
            1.0
        }
    }

    /// A little beyond fit, the floor manual zoom-out stops at.
    pub fn zoom_out_floor(bounds: &Rect, pane: (f32, f32)) -> f32 {
        let fit = Self::fit_zoom(bounds, pane);
        let floor = fit * 0.8;
        if floor.is_finite() && floor > 0.0 {
            floor
        } else {
            fit
        }
    }

    /// Whole graph visible, centred in the pane.
    pub fn fit(bounds: &Rect, pane: (f32, f32), fit: &ZoomToFit) -> Self {
        let zoom = Self::fit_zoom(bounds, pane);
        Self {
            pan: (
                pane.0 * 0.5 - fit.centre.0 * zoom,
                pane.1 * 0.5 - fit.centre.1 * zoom,
            ),
            zoom,
        }
    }

    /// Same zoom, panned so `rect`'s centre lands in the pane's centre.
    pub fn centred_on(&self, rect: &Rect, pane: (f32, f32)) -> Self {
        let centre = rect.centre();
        Self {
            pan: (
                pane.0 * 0.5 - centre.0 * self.zoom,
                pane.1 * 0.5 - centre.1 * self.zoom,
            ),
            zoom: self.zoom,
        }
    }
}


/// World-space graph geometry for the canvas shape layer.
///
/// All coordinates are local to the world container: the layout's world bounds
/// are translated to `(0, 0)` so the container can sit at the canvas origin,
/// scale about `(0, 0)` and pan with a live offset while preserving
/// `screen = world * zoom + pan`.
#[derive(Debug, Clone)]
pub struct WorldGeometry {
    pub width: f32,
    pub height: f32,
    pub lanes: Vec<WorldLane>,
    pub edges: Vec<WorldEdge>,
    pub cards: Vec<WorldCard>,
}

#[derive(Debug, Clone)]
pub struct WorldLane {
    pub rect: Rect,
    pub kind_type: Option<String>,
}

#[derive(Debug, Clone)]
pub struct WorldEdge {
    pub from: String,
    pub to: String,
    /// Pre-sampled polyline in world-local coordinates, endpoints included.
    pub points: Vec<[f32; 2]>,
    /// Pre-computed arrowhead triangle at the edge end.
    pub arrow: [[f32; 2]; 3],
    pub flags: EdgeFlags,
}

#[derive(Debug, Clone)]
pub struct WorldCard {
    pub id: String,
    pub rect: Rect,
    pub ghost: bool,
}

/// Pre-compute the world-space shape geometry once per layout revision: lanes,
/// sampled edge polylines, arrowheads and card rects, all translated by
/// `-bounds.origin` so the world container can be placed at `(0, 0)`.
pub fn world_geometry(layout: &Layout, arrow_size: f32) -> WorldGeometry {
    let ox = layout.bounds.x;
    let oy = layout.bounds.y;
    let local = |rect: &Rect| Rect {
        x: rect.x - ox,
        y: rect.y - oy,
        w: rect.w,
        h: rect.h,
    };
    let lanes = layout
        .lanes
        .iter()
        .map(|lane| WorldLane {
            rect: local(&lane.rect),
            kind_type: lane.kind_type.clone(),
        })
        .collect();
    let edges = layout
        .edges
        .iter()
        .filter_map(|edge| {
            let points: Vec<[f32; 2]> = if edge.path.is_empty() {
                cubic_points(edge.start, edge.c1, edge.c2, edge.end, 20)
                    .into_iter()
                    .map(|(x, y)| [x - ox, y - oy])
                    .collect()
            } else {
                edge.path
                    .iter()
                    .map(|(x, y)| [x - ox, y - oy])
                    .collect()
            };
            if points.len() < 2 {
                return None;
            }
            let last = points[points.len() - 1];
            let prev = points[points.len() - 2];
            let arrow = arrowhead((last[0], last[1]), (prev[0], prev[1]), arrow_size);
            Some(WorldEdge {
                from: edge.from.clone(),
                to: edge.to.clone(),
                points,
                arrow: [
                    [arrow[0].0, arrow[0].1],
                    [arrow[1].0, arrow[1].1],
                    [arrow[2].0, arrow[2].1],
                ],
                flags: edge.flags,
            })
        })
        .collect();
    let cards = layout
        .cards
        .iter()
        .map(|card| WorldCard {
            id: card.id.clone(),
            rect: local(&card.rect),
            ghost: card.ghost,
        })
        .collect();
    WorldGeometry {
        width: layout.bounds.w.max(1.0),
        height: layout.bounds.h.max(1.0),
        lanes,
        edges,
        cards,
    }
}

/// A press/release pair is a click when it moved at most 4 points.
pub fn is_click(start: (f32, f32), end: (f32, f32)) -> bool {
    let dx = end.0 - start.0;
    let dy = end.1 - start.1;
    dx * dx + dy * dy <= 16.0
}

/// Normalise two marquee endpoints (including reverse drags) into a positive rect.
pub fn marquee_rect(start: (f32, f32), end: (f32, f32)) -> Rect {
    Rect {
        x: start.0.min(end.0),
        y: start.1.min(end.1),
        w: (start.0 - end.0).abs(),
        h: (start.1 - end.1).abs(),
    }
}

/// Whether two axis-aligned rectangles overlap with positive area.
pub fn rects_intersect(a: &Rect, b: &Rect) -> bool {
    a.x < b.x + b.w && a.x + a.w > b.x && a.y < b.y + b.h && a.y + a.h > b.y
}

/// World centre under the cursor: screen travel divided by zoom.
pub fn drag_centre(
    start_centre: (f32, f32),
    press: (f32, f32),
    now: (f32, f32),
    zoom: f32,
) -> (f32, f32) {
    let zoom = if zoom.is_finite() && zoom > 0.0 {
        zoom
    } else {
        1.0
    };
    (
        start_centre.0 + (now.0 - press.0) / zoom,
        start_centre.1 + (now.1 - press.1) / zoom,
    )
}

/// What one wheel step means: zoom by the vertical delta, or pan by both.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ScrollIntent {
    Zoom(f32),
    Pan((f32, f32)),
}

/// Plain and `⌘` wheel zoom; `shift` or a horizontal-only swipe pans.
pub fn scroll_intent(shift: bool, delta: (f32, f32)) -> ScrollIntent {
    let (dx, dy) = delta;
    if shift || (dx != 0.0 && dy == 0.0) {
        ScrollIntent::Pan(delta)
    } else {
        ScrollIntent::Zoom(dy)
    }
}

/// Screen-space pan for one wheel step: horizontal follows the gesture,
/// vertical is inverted so the graph moves with the fingers.
pub fn scroll_pan(delta: (f32, f32)) -> (f32, f32) {
    (delta.0, -delta.1)
}

/// Zoom factor for one wheel step (a scroll away from the viewer zooms in).
pub fn zoom_factor(dy: f32) -> f32 {
    let factor = 1.0025f32.powf(-dy);
    if factor.is_finite() && factor > 0.0 {
        factor.clamp(1.0 / MAX_ZOOM_FACTOR, MAX_ZOOM_FACTOR)
    } else {
        1.0
    }
}

/// Screen rect of a world rect under `viewport`.
pub fn screen_rect(rect: &Rect, viewport: &Viewport) -> Rect {
    let (x, y) = viewport.screen((rect.x, rect.y));
    Rect {
        x,
        y,
        w: rect.w * viewport.zoom,
        h: rect.h * viewport.zoom,
    }
}

/// Filled arrowhead at `end`, pointing from `control` toward `end`.
pub fn arrowhead(end: (f32, f32), control: (f32, f32), size: f32) -> [(f32, f32); 3] {
    let dx = end.0 - control.0;
    let dy = end.1 - control.1;
    let length = (dx * dx + dy * dy).sqrt();
    let axis = if length > f32::EPSILON && length.is_finite() {
        (dx / length, dy / length)
    } else {
        (1.0, 0.0)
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

/// Sample a cubic Bézier into a polyline, endpoints included.
pub fn cubic_points(
    start: (f32, f32),
    c1: (f32, f32),
    c2: (f32, f32),
    end: (f32, f32),
    steps: usize,
) -> Vec<(f32, f32)> {
    let steps = steps.max(2);
    (0..=steps)
        .map(|index| {
            let t = index as f32 / steps as f32;
            let u = 1.0 - t;
            let (a, b, c, d) = (u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t);
            (
                a * start.0 + b * c1.0 + c * c2.0 + d * end.0,
                a * start.1 + b * c1.1 + c * c2.1 + d * end.1,
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: f32, y: f32, w: f32, h: f32) -> Rect {
        Rect { x, y, w, h }
    }

    #[test]
    fn projection_round_trips_and_zooms_around_a_cursor() {
        let mut viewport = Viewport {
            pan: (10.0, 20.0),
            zoom: 2.0,
        };
        assert_eq!(viewport.screen((5.0, 5.0)), (20.0, 30.0));
        assert_eq!(viewport.world((20.0, 30.0)), (5.0, 5.0));
        let cursor = (100.0, 80.0);
        let world = viewport.world(cursor);
        viewport.zoom_at(cursor, 1.5, 0.0);
        let after = viewport.screen(world);
        assert!((after.0 - cursor.0).abs() < 1e-3 && (after.1 - cursor.1).abs() < 1e-3);
    }

    #[test]
    fn fit_centres_the_bounds_in_the_pane() {
        let bounds = rect(0.0, 0.0, 200.0, 100.0);
        let pane = (100.0, 100.0);
        let zoom_to_fit = ZoomToFit {
            centre: bounds.centre(),
        };
        let viewport = Viewport::fit(&bounds, pane, &zoom_to_fit);
        assert!((viewport.zoom - 0.5).abs() < 1e-6);
        let centre = viewport.screen(bounds.centre());
        assert!((centre.0 - 50.0).abs() < 1e-6 && (centre.1 - 50.0).abs() < 1e-6);
    }

    #[test]
    fn click_marquee_and_wheel_helpers() {
        assert!(is_click((0.0, 0.0), (3.0, 0.0)));
        assert!(!is_click((0.0, 0.0), (5.0, 0.0)));
        let area = marquee_rect((50.0, 40.0), (10.0, 10.0));
        assert_eq!(area, rect(10.0, 10.0, 40.0, 30.0));
        assert!(rects_intersect(&area, &rect(20.0, 20.0, 5.0, 5.0)));
        assert!(!rects_intersect(&area, &rect(60.0, 60.0, 5.0, 5.0)));
        assert_eq!(
            scroll_intent(true, (0.0, -12.0)),
            ScrollIntent::Pan((0.0, -12.0))
        );
        assert_eq!(
            scroll_intent(false, (4.0, 0.0)),
            ScrollIntent::Pan((4.0, 0.0))
        );
        assert_eq!(
            scroll_intent(false, (0.0, -12.0)),
            ScrollIntent::Zoom(-12.0)
        );
        assert_eq!(scroll_pan((0.0, -12.0)), (0.0, 12.0));
        assert!(zoom_factor(-120.0) > 1.0);
    }

    #[test]
    fn drag_centre_divides_travel_by_zoom() {
        assert_eq!(
            drag_centre((100.0, 100.0), (10.0, 10.0), (30.0, 30.0), 2.0),
            (110.0, 110.0)
        );
        assert_eq!(
            drag_centre((100.0, 100.0), (0.0, 0.0), (20.0, 0.0), 0.0),
            (120.0, 100.0)
        );
    }

    #[test]
    fn arrowhead_points_from_control_to_end() {
        let [apex, left, right] = arrowhead((10.0, 0.0), (0.0, 0.0), 4.0);
        assert_eq!(apex, (10.0, 0.0));
        assert!(left.0 < apex.0 && right.0 < apex.0);
    }
}
