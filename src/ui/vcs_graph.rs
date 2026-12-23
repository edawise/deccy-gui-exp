//! Shared VCS revision-graph gutter painting and lane geometry.
//!
//! The lane layout comes from [`crate::revisions::history_graph`]; this module
//! only projects one row's lanes into a Rune [`Shape`]. Compare and the history
//! overlay both paint the same revision gutters from the same pure row data.

use rune::{Color, Shape, StrokeStyle};

use crate::revisions::{branch_curve_controls, HistoryRowGraph};

use super::theme::Theme;

/// One revision row's fixed height in the VCS gutter/list.
pub(crate) const ROW_H: f32 = 28.0;
/// Horizontal step between lanes.
const LANE_STEP: f32 = 10.0;
/// Left inset of the first lane.
const LANE_INSET: f32 = 6.0;

/// Width of a gutter carrying `lane_count` lanes (`6 + lanes * 10`).
pub(crate) fn gutter_width(lane_count: usize) -> f32 {
    LANE_INSET + lane_count.max(1) as f32 * LANE_STEP
}

/// The horizontal centre of lane `lane` inside the gutter.
pub(crate) fn lane_x(lane: usize) -> f32 {
    LANE_INSET + lane as f32 * LANE_STEP
}

/// The lane palette: accent, ok, warn, purple, cycling by lane index.
pub(crate) fn lane_color(lane: usize, t: &Theme) -> Color {
    match lane % 4 {
        0 => t.accent,
        1 => t.ok,
        2 => t.warn,
        _ => t.purple,
    }
}

fn cubic_points(
    p0: [f32; 2],
    p1: [f32; 2],
    p2: [f32; 2],
    p3: [f32; 2],
    steps: usize,
) -> Vec<[f32; 2]> {
    let mut points = Vec::with_capacity(steps + 1);
    for step in 0..=steps {
        let t = step as f32 / steps as f32;
        let u = 1.0 - t;
        let u2 = u * u;
        let t2 = t * t;
        let x = u2 * u * p0[0]
            + 3.0 * u2 * t * p1[0]
            + 3.0 * u * t2 * p2[0]
            + t2 * t * p3[0];
        let y = u2 * u * p0[1]
            + 3.0 * u2 * t * p1[1]
            + 3.0 * u * t2 * p2[1]
            + t2 * t * p3[1];
        points.push([x, y]);
    }
    points
}

fn straight(lane: usize, y0: f32, _y1: f32) -> [f32; 2] {
    [lane_x(lane), y0]
}

/// Paint one history row's lane gutter: through lanes, converging lanes into
/// the dot, branching curves out of the dot, and the dot itself.
pub(crate) fn row_gutter_shape(
    row: &HistoryRowGraph,
    lane_count: usize,
    height: f32,
    t: &Theme,
) -> Shape {
    let mut shape = Shape::new();
    let mid = height * 0.5;
    let lanes = lane_count.max(row.dot_lane + 1).max(1);

    for &lane in &row.through_lanes {
        if lane >= lanes {
            continue;
        }
        let a = straight(lane, 0.0, height);
        let b = straight(lane, height, height);
        shape = shape.stroke_styled(vec![a, b], false, 2.0, StrokeStyle::new(), lane_color(lane, t));
    }

    for &lane in &row.incoming_lanes {
        if lane >= lanes {
            continue;
        }
        let points = if lane == row.dot_lane {
            let a = [lane_x(lane), 0.0];
            let b = [lane_x(row.dot_lane), mid];
            shape = shape.stroke_styled(
                vec![a, b],
                false,
                2.0,
                StrokeStyle::new(),
                lane_color(lane, t),
            );
            continue;
        } else {
            let from = (lane_x(lane), 0.0);
            let to = (lane_x(row.dot_lane), mid);
            let (c1, c2) = branch_curve_controls(from, to);
            cubic_points(
                [from.0, from.1],
                [c1.0, c1.1],
                [c2.0, c2.1],
                [to.0, to.1],
                12,
            )
        };
        shape = shape.stroke_styled(
            points,
            false,
            2.0,
            StrokeStyle::new(),
            lane_color(lane, t),
        );
    }

    for &lane in &row.outgoing_lanes {
        if lane >= lanes {
            continue;
        }
        if lane == row.dot_lane {
            let a = [lane_x(row.dot_lane), mid];
            let b = [lane_x(lane), height];
            shape = shape.stroke_styled(
                vec![a, b],
                false,
                2.0,
                StrokeStyle::new(),
                lane_color(lane, t),
            );
            continue;
        }
        let from = (lane_x(row.dot_lane), mid);
        let to = (lane_x(lane), height);
        let (c1, c2) = branch_curve_controls(from, to);
        let points = cubic_points(
            [from.0, from.1],
            [c1.0, c1.1],
            [c2.0, c2.1],
            [to.0, to.1],
            12,
        );
        shape = shape.stroke_styled(
            points,
            false,
            2.0,
            StrokeStyle::new(),
            lane_color(lane, t),
        );
    }

    let centre = [lane_x(row.dot_lane), mid];
    let radius = 3.0_f32;
    let diamond = vec![
        [centre[0], centre[1] - radius],
        [centre[0] + radius, centre[1]],
        [centre[0], centre[1] + radius],
        [centre[0] - radius, centre[1]],
    ];
    shape.fill(diamond, lane_color(row.dot_lane, t))
}

/// The working-tree row's gutter: a quiet lane stub and accent dot.
pub(crate) fn worktree_gutter_shape(height: f32, t: &Theme) -> Shape {
    let mut shape = Shape::new();
    let x = lane_x(0);
    let mid = height * 0.5;
    shape = shape.stroke_styled(
        vec![[x, 0.0], [x, height]],
        false,
        2.0,
        StrokeStyle::new(),
        t.accent.alpha(0.55),
    );
    let radius = 3.0_f32;
    shape = shape.fill(
        vec![
            [x, mid - radius],
            [x + radius, mid],
            [x, mid + radius],
            [x - radius, mid],
        ],
        t.accent,
    );
    shape
}
