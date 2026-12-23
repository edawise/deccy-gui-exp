//! Contracts for the pure `Model → world geometry` projection.
//!
//! No UI types live here. `layout()` returns world coordinates; the pane applies
//! `screen = world * zoom + pan`. The tests below are the gate.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use crate::model::Model;

const DECISION_W: f32 = 216.;
const DECISION_H: f32 = 64.;
const CONNECTOR_W: f32 = 176.;
const CONNECTOR_H: f32 = 48.;
const GHOST_W: f32 = 160.;
const GHOST_H: f32 = 40.;
/// Vertical gap between ranks (the graph flows top to bottom).
const LAYER_DX: f32 = 110.;
/// Horizontal gap between siblings inside one rank.
const ROW_DY: f32 = 28.;
const MARGIN: f32 = 60.;
const BACK_BASE: f32 = 80.;
const BACK_STEP: f32 = 16.;
const BACK_THRESHOLD: f32 = 24.;
/// Grouped (by-type) layout geometry.
const LANE_GUTTER: f32 = 56.;
const LANE_PAD_X: f32 = 20.;
const LANE_TOP_PAD: f32 = 12.;
const LANE_HEADER_H: f32 = 28.;
const LANE_HEADER_GAP: f32 = 22.;
const LANE_BOTTOM_PAD: f32 = 24.;
const CHANNEL_OFFSET: f32 = 28.;
const BELOW_LANE_OFFSET: f32 = 28.;
/// Clustered grouped layout geometry: compact per-type boxes tiled in a grid.
const CLUSTER_PAD: f32 = 16.;
const CLUSTER_HEADER_TOP: f32 = 12.;
const CLUSTER_HEADER_GAP: f32 = 18.;
const CLUSTER_ROW_GAP: f32 = 20.;
const CLUSTER_CARD_GAP: f32 = 20.;
const CLUSTER_GRID_GAP_X: f32 = 48.;
const CLUSTER_GRID_GAP_Y: f32 = 48.;
/// Clearance used by the orthogonal router around every card.
const ROUTE_GAP: f32 = 12.;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub fn right(&self) -> f32 {
        self.x + self.w
    }

    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }

    pub fn centre(&self) -> (f32, f32) {
        (self.x + self.w * 0.5, self.y + self.h * 0.5)
    }

    /// Touching edges do not overlap; only a strictly positive area in common does.
    #[allow(dead_code)] // part of the pure geometry contract, exercised by tests
    pub fn overlaps(&self, other: &Rect) -> bool {
        self.x < other.right()
            && other.x < self.right()
            && self.y < other.bottom()
            && other.y < self.bottom()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Card {
    pub id: String,
    pub rect: Rect,
    pub rank: usize,
    pub ghost: bool,
}

/// Styling facts carried by one arrow. Condensed arrows OR the flags of every hop.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct EdgeFlags {
    pub stale: bool,
    pub unpinned: bool,
    pub dangling: bool,
    pub cycle: bool,
}

impl std::ops::BitOr for EdgeFlags {
    type Output = Self;

    fn bitor(self, rhs: Self) -> Self::Output {
        Self {
            stale: self.stale || rhs.stale,
            unpinned: self.unpinned || rhs.unpinned,
            dangling: self.dangling || rhs.dangling,
            cycle: self.cycle || rhs.cycle,
        }
    }
}

impl std::ops::BitOrAssign for EdgeFlags {
    fn bitor_assign(&mut self, rhs: Self) {
        *self = *self | rhs;
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct EdgeGeom {
    pub from: String,
    pub to: String,
    pub start: (f32, f32),
    pub c1: (f32, f32),
    pub c2: (f32, f32),
    pub end: (f32, f32),
    /// Full orthogonal polyline including `start` and `end` for grouped layouts;
    /// empty for the flow layout (which routes through `c1`/`c2`).
    pub path: Vec<(f32, f32)>,
    /// A back edge (target not strictly below its source, or a cycle) loops sideways visibly.
    pub back: bool,
    /// Styling flags for this arrow, OR'd across hops when connectors are hidden.
    pub flags: EdgeFlags,
}

/// Pure data for the pane's `f` key: the centre of the graph bounds.
/// The pane computes the raw fit `(pane.w / bounds.w).min(pane.h / bounds.h)` with no
/// floor or ceiling so the whole graph always fits, and pans so `centre` lands in the
/// pane's centre.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ZoomToFit {
    pub centre: (f32, f32),
}

/// One structural type region: a disjoint lane (or compact cluster box) holding every card
/// of one exact `kind_type` (or, for `None`, every untyped/ghost card).
#[derive(Debug, Clone, PartialEq)]
pub struct Lane {
    pub kind_type: Option<String>,
    pub label: String,
    pub rect: Rect,
    pub header: Rect,
    pub members: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Layout {
    pub cards: Vec<Card>,
    pub edges: Vec<EdgeGeom>,
    pub bounds: Rect,
    pub zoom_to_fit: ZoomToFit,
    /// Type lanes for the grouped layout; empty for the flow layout.
    pub lanes: Vec<Lane>,
    /// Whether hidden connector chains were condensed into direct edges when
    /// this flow layout routed its edges. Grouped layouts ignore it.
    pub condensed: bool,
}

fn card_size(model: &Model, id: &str) -> (f32, f32) {
    if model.ghosts.contains_key(id) {
        (GHOST_W, GHOST_H)
    } else {
        match model
            .nodes
            .get(id)
            .expect("layout card must name a node or ghost")
            .kind
        {
            deccy::record::Kind::Decision => (DECISION_W, DECISION_H),
            deccy::record::Kind::Connector => (CONNECTOR_W, CONNECTOR_H),
        }
    }
}

/// Longest-path layering, with a bounded second pass for nodes in or below a cycle.
fn rank(
    ids: &BTreeSet<String>,
    edges: &[(String, String)],
    predecessors: &BTreeMap<String, BTreeSet<String>>,
    successors: &BTreeMap<String, BTreeSet<String>>,
) -> BTreeMap<String, usize> {
    let mut indegree: BTreeMap<String, usize> = ids.iter().map(|id| (id.clone(), 0)).collect();
    for (from, to) in edges {
        if indegree.contains_key(to) && indegree.contains_key(from) {
            *indegree.get_mut(to).expect("edge target was initialised") += 1;
        }
    }

    let mut ranks: BTreeMap<String, usize> = BTreeMap::new();
    let mut remaining: BTreeSet<String> = ids.clone();
    let mut ready: BTreeSet<String> = ids
        .iter()
        .filter(|id| indegree[*id] == 0)
        .cloned()
        .collect();
    while let Some(id) = ready.iter().next().cloned() {
        ready.remove(&id);
        remaining.remove(&id);
        let rank = predecessors[&id]
            .iter()
            .filter_map(|pred| ranks.get(pred).copied())
            .max()
            .map_or(0, |value| value + 1);
        ranks.insert(id.clone(), rank);
        for next in &successors[&id] {
            let degree = indegree.get_mut(next).expect("successor was initialised");
            *degree = degree.saturating_sub(1);
            if *degree == 0 && remaining.contains(next) {
                ready.insert(next.clone());
            }
        }
    }

    while !remaining.is_empty() {
        let mut progressed = false;
        for id in remaining.clone() {
            if predecessors[&id]
                .iter()
                .all(|pred| ranks.contains_key(pred))
            {
                let rank = predecessors[&id]
                    .iter()
                    .filter_map(|pred| ranks.get(pred).copied())
                    .max()
                    .map_or(0, |value| value + 1);
                ranks.insert(id.clone(), rank);
                remaining.remove(&id);
                progressed = true;
            }
        }
        if !progressed {
            // Everything left is one or more closed cycles. One shared rank keeps the walk
            // bounded; back-edge offsets make the loops visible in the pane.
            let next_rank = ranks.values().copied().max().map_or(0, |value| value + 1);
            for id in remaining.clone() {
                ranks.insert(id.clone(), next_rank);
                remaining.remove(&id);
            }
        }
    }
    ranks
}

fn reorder_layer(
    rank: usize,
    neighbour_rank: usize,
    layers: &mut BTreeMap<usize, Vec<String>>,
    predecessors: &BTreeMap<String, BTreeSet<String>>,
    successors: &BTreeMap<String, BTreeSet<String>>,
) {
    let Some(neighbours) = layers.get(&neighbour_rank) else {
        return;
    };
    let positions: BTreeMap<&str, usize> = neighbours
        .iter()
        .enumerate()
        .map(|(index, id)| (id.as_str(), index))
        .collect();
    let Some(current) = layers.get(&rank) else {
        return;
    };
    let mut keyed: Vec<(f32, String)> = current
        .iter()
        .enumerate()
        .map(|(index, id)| {
            let adjacent = if neighbour_rank < rank {
                predecessors.get(id)
            } else {
                successors.get(id)
            };
            let indices: Vec<f32> = adjacent
                .into_iter()
                .flat_map(|set| set.iter())
                .filter_map(|other| positions.get(other.as_str()).copied())
                .map(|value| value as f32)
                .collect();
            let barycentre = if indices.is_empty() {
                index as f32
            } else {
                indices.iter().sum::<f32>() / indices.len() as f32
            };
            (barycentre, id.clone())
        })
        .collect();
    keyed.sort_by(|left, right| {
        left.0
            .total_cmp(&right.0)
            .then_with(|| left.1.cmp(&right.1))
    });
    layers.insert(rank, keyed.into_iter().map(|(_, id)| id).collect());
}

/// One planned arrow, before world coordinates are assigned.
struct Plan {
    from: String,
    to: String,
    flags: EdgeFlags,
}

fn flags_of(edge: &crate::model::VisEdge) -> EdgeFlags {
    EdgeFlags {
        stale: edge.stale,
        unpinned: edge.unpinned,
        dangling: edge.dangling,
        cycle: edge.cycle,
    }
}

fn plain_plans(model: &Model) -> Vec<Plan> {
    model
        .edges
        .iter()
        .map(|edge| Plan {
            from: edge.from.clone(),
            to: edge.to.clone(),
            flags: flags_of(edge),
        })
        .collect()
}

/// Walk the connector-only graph once for every connector: forward reachable
/// non-connector endpoints and backward reachable starts, with the flags of
/// every hop OR'd across all paths. The acyclic case is a reverse/forward
/// topological dynamic program (linear in the connector DAG); a cyclic
/// connector graph uses a monotone fixed point so it is always cycle-safe.
fn connector_reachability<'a>(
    model: &Model,
    edges: &[&'a crate::model::VisEdge],
) -> (
    BTreeMap<&'a str, BTreeMap<&'a str, EdgeFlags>>,
    BTreeMap<&'a str, BTreeMap<&'a str, EdgeFlags>>,
) {
    let is_connector = |id: &str| {
        model
            .nodes
            .get(id)
            .is_some_and(|node| node.kind == deccy::record::Kind::Connector)
    };
    let mut connectors: BTreeSet<&'a str> = BTreeSet::new();
    let mut out: BTreeMap<&'a str, Vec<(&'a str, EdgeFlags)>> = BTreeMap::new();
    let mut inc: BTreeMap<&'a str, Vec<(&'a str, EdgeFlags)>> = BTreeMap::new();
    let mut cadj: BTreeMap<&'a str, Vec<&'a str>> = BTreeMap::new();
    let mut indegree: BTreeMap<&'a str, usize> = BTreeMap::new();
    for edge in edges {
        let from_conn = is_connector(&edge.from);
        let to_conn = is_connector(&edge.to);
        let flags = flags_of(edge);
        if from_conn {
            connectors.insert(edge.from.as_str());
            out.entry(edge.from.as_str())
                .or_default()
                .push((edge.to.as_str(), flags));
        }
        if to_conn {
            connectors.insert(edge.to.as_str());
            inc.entry(edge.to.as_str())
                .or_default()
                .push((edge.from.as_str(), flags));
        }
        if from_conn && to_conn {
            cadj.entry(edge.from.as_str())
                .or_default()
                .push(edge.to.as_str());
            *indegree.entry(edge.to.as_str()).or_insert(0) += 1;
        }
    }
    for connector in &connectors {
        indegree.entry(connector).or_insert(0);
    }
    let mut ready: BTreeSet<&'a str> = indegree
        .iter()
        .filter(|(_, degree)| **degree == 0)
        .map(|(id, _)| *id)
        .collect();
    let mut topo: Vec<&'a str> = Vec::with_capacity(connectors.len());
    while let Some(current) = ready.iter().next().copied() {
        ready.remove(current);
        topo.push(current);
        if let Some(nexts) = cadj.get(current) {
            for next in nexts {
                if let Some(degree) = indegree.get_mut(next) {
                    *degree = degree.saturating_sub(1);
                    if *degree == 0 {
                        ready.insert(next);
                    }
                }
            }
        }
    }
    let mut forward: BTreeMap<&'a str, BTreeMap<&'a str, EdgeFlags>> = connectors
        .iter()
        .map(|connector| (*connector, BTreeMap::new()))
        .collect();
    let mut backward: BTreeMap<&'a str, BTreeMap<&'a str, EdgeFlags>> = connectors
        .iter()
        .map(|connector| (*connector, BTreeMap::new()))
        .collect();
    if topo.len() == connectors.len() {
        for &connector in topo.iter().rev() {
            let mut map: BTreeMap<&'a str, EdgeFlags> = BTreeMap::new();
            if let Some(list) = out.get(connector) {
                for &(to, edge_flags) in list {
                    if is_connector(to) {
                        if let Some(sub) = forward.get(to) {
                            for (&target, &sub_flags) in sub {
                                *map.entry(target).or_default() |= edge_flags | sub_flags;
                            }
                        }
                    } else {
                        *map.entry(to).or_default() |= edge_flags;
                    }
                }
            }
            forward.insert(connector, map);
        }
        for &connector in &topo {
            let mut map: BTreeMap<&'a str, EdgeFlags> = BTreeMap::new();
            if let Some(list) = inc.get(connector) {
                for &(from, edge_flags) in list {
                    if is_connector(from) {
                        if let Some(sub) = backward.get(from) {
                            for (&start, &sub_flags) in sub {
                                *map.entry(start).or_default() |= edge_flags | sub_flags;
                            }
                        }
                    } else {
                        *map.entry(from).or_default() |= edge_flags;
                    }
                }
            }
            backward.insert(connector, map);
        }
    } else {
        // Cyclic connector graph: monotone fixed point over all connectors.
        loop {
            let previous_forward = forward.clone();
            let previous_backward = backward.clone();
            for &connector in &connectors {
                let mut map: BTreeMap<&'a str, EdgeFlags> = BTreeMap::new();
                if let Some(list) = out.get(connector) {
                    for &(to, edge_flags) in list {
                        if is_connector(to) {
                            if let Some(sub) = previous_forward.get(to) {
                                for (&target, &sub_flags) in sub {
                                    *map.entry(target).or_default() |= edge_flags | sub_flags;
                                }
                            }
                        } else {
                            *map.entry(to).or_default() |= edge_flags;
                        }
                    }
                }
                forward.insert(connector, map);
                let mut map: BTreeMap<&'a str, EdgeFlags> = BTreeMap::new();
                if let Some(list) = inc.get(connector) {
                    for &(from, edge_flags) in list {
                        if is_connector(from) {
                            if let Some(sub) = previous_backward.get(from) {
                                for (&start, &sub_flags) in sub {
                                    *map.entry(start).or_default() |= edge_flags | sub_flags;
                                }
                            }
                        } else {
                            *map.entry(from).or_default() |= edge_flags;
                        }
                    }
                }
                backward.insert(connector, map);
            }
            if forward == previous_forward && backward == previous_backward {
                break;
            }
        }
    }
    (forward, backward)
}

/// Replace each connector chain with one premise-to-conclusion arrow, OR'ing flags across hops.
fn condensed_plans_impl(model: &Model, edges: &[&crate::model::VisEdge]) -> Vec<Plan> {
    let is_connector = |id: &str| {
        model
            .nodes
            .get(id)
            .is_some_and(|node| node.kind == deccy::record::Kind::Connector)
    };
    let (forward, backward) = connector_reachability(model, edges);
    let mut merged: BTreeMap<(String, String), EdgeFlags> = BTreeMap::new();
    for edge in edges {
        let flags = flags_of(edge);
        let starts: Vec<(&str, EdgeFlags)> = if is_connector(&edge.from) {
            backward
                .get(edge.from.as_str())
                .map(|map| map.iter().map(|(start, flags)| (*start, *flags)).collect())
                .unwrap_or_default()
        } else {
            vec![(edge.from.as_str(), EdgeFlags::default())]
        };
        let ends: Vec<(&str, EdgeFlags)> = if is_connector(&edge.to) {
            forward
                .get(edge.to.as_str())
                .map(|map| map.iter().map(|(end, flags)| (*end, *flags)).collect())
                .unwrap_or_default()
        } else {
            vec![(edge.to.as_str(), EdgeFlags::default())]
        };
        for &(from, start_flags) in &starts {
            for &(to, end_flags) in &ends {
                if from != to {
                    let combined = start_flags | end_flags | flags;
                    *merged
                        .entry((from.to_string(), to.to_string()))
                        .or_default() |= combined;
                }
            }
        }
    }
    merged
        .into_iter()
        .map(|((from, to), flags)| Plan { from, to, flags })
        .collect()
}

/// Replace each connector chain with one premise-to-conclusion arrow, OR'ing flags across hops.
fn condensed_plans(model: &Model) -> Vec<Plan> {
    let edges: Vec<&crate::model::VisEdge> = model.edges.iter().collect();
    condensed_plans_impl(model, &edges)
}

/// Visible ids and edge plans for a grouped layout. With `visible` set, filter
/// edges to the same kept endpoints the old full-model filtered clone kept,
/// without cloning the model.
fn grouped_ids_and_plans(
    model: &Model,
    hide: bool,
    visible: Option<&BTreeSet<String>>,
) -> (BTreeSet<String>, Vec<Plan>) {
    let ids = match visible {
        Some(visible) => visible_ids(model, hide, visible),
        None => all_visible_ids(model, hide),
    };
    if visible.is_none() {
        let plans = if hide {
            condensed_plans(model)
        } else {
            plain_plans(model)
        };
        return (ids, plans);
    }
    let keep = |id: &str| {
        ids.contains(id)
            || (hide
                && model
                    .nodes
                    .get(id)
                    .is_some_and(|node| node.kind == deccy::record::Kind::Connector))
    };
    let edges: Vec<&crate::model::VisEdge> = model
        .edges
        .iter()
        .filter(|edge| keep(&edge.from) && keep(&edge.to))
        .collect();
    let plans = if hide {
        condensed_plans_impl(model, &edges)
    } else {
        edges
            .into_iter()
            .map(|edge| Plan {
                from: edge.from.clone(),
                to: edge.to.clone(),
                flags: flags_of(edge),
            })
            .collect()
    };
    (ids, plans)
}

fn route_edges(
    plans: &[Plan],
    rects: &BTreeMap<String, Rect>,
    ranks: &BTreeMap<String, usize>,
    condensed: bool,
) -> Vec<EdgeGeom> {
    let mut sibling: BTreeMap<(usize, usize), usize> = BTreeMap::new();
    let mut edges = Vec::new();
    for plan in plans {
        let (Some(from), Some(to)) = (rects.get(&plan.from), rects.get(&plan.to)) else {
            continue;
        };
        let start = (from.x + from.w * 0.5, from.bottom());
        let end = (to.x + to.w * 0.5, to.y);
        let from_rank = ranks[&plan.from];
        let to_rank = ranks[&plan.to];
        // Ranks that do not increase leave no clean downward channel; loop those sideways.
        let back =
            plan.flags.cycle || to_rank <= from_rank || to.y < from.bottom() + BACK_THRESHOLD;
        let index = sibling.entry((from_rank, to_rank)).or_default();
        let k = *index;
        *index += 1;
        let middle = (start.1 + end.1) * 0.5;
        let mut c1 = (start.0, middle);
        let mut c2 = (end.0, middle);
        if back {
            let sign = if end.0 >= start.0 { 1. } else { -1. };
            let offset = sign * (BACK_BASE + BACK_STEP * k as f32);
            c1.0 += offset;
            c2.0 += offset;
        } else if condensed && to_rank > from_rank + 1 {
            // A multi-rank (e.g. condensed) forward edge used to run straight
            // through any visible card in an intermediate rank. If the
            // midpoint Bezier actually crosses such a card, reroute it
            // sideways (like a back edge) far enough to clear every
            // intermediate card; unobstructed edges keep their routing.
            let obstacles: Vec<Rect> = rects
                .iter()
                .filter(|(id, rect)| {
                    id.as_str() != plan.from.as_str()
                        && id.as_str() != plan.to.as_str()
                        && rect.bottom() > start.1
                        && rect.y < end.1
                })
                .map(|(_, rect)| *rect)
                .collect();
            let bezier_hits = |c1: (f32, f32), c2: (f32, f32), obstacles: &[Rect]| -> bool {
                obstacles.iter().any(|rect| {
                    (c1.0 > rect.x && c1.0 < rect.right() && c1.1 > rect.y && c1.1 < rect.bottom())
                        || (c2.0 > rect.x
                            && c2.0 < rect.right()
                            && c2.1 > rect.y
                            && c2.1 < rect.bottom())
                }) || (1..100).any(|step| {
                    let t = step as f32 / 100.;
                    let u = 1. - t;
                    let point = (
                        u * u * u * start.0
                            + 3. * u * u * t * c1.0
                            + 3. * u * t * t * c2.0
                            + t * t * t * end.0,
                        u * u * u * start.1
                            + 3. * u * u * t * c1.1
                            + 3. * u * t * t * c2.1
                            + t * t * t * end.1,
                    );
                    obstacles.iter().any(|rect| {
                        point.0 > rect.x
                            && point.0 < rect.right()
                            && point.1 > rect.y
                            && point.1 < rect.bottom()
                    })
                })
            };
            if !obstacles.is_empty() && bezier_hits(c1, c2, &obstacles) {
                let max_right = obstacles
                    .iter()
                    .map(|rect| rect.right())
                    .fold(f32::MIN, f32::max);
                let min_left = obstacles.iter().map(|rect| rect.x).fold(f32::MAX, f32::min);
                let mut chosen: Option<(f32, f32)> = None;
                for step in 0..24 {
                    let clearance = 24. + BACK_STEP * (k as f32) + 32. * step as f32;
                    for channel_x in [max_right + clearance, min_left - clearance] {
                        let candidate = (channel_x, middle);
                        if !bezier_hits(candidate, candidate, &obstacles) {
                            chosen = Some(candidate);
                            break;
                        }
                    }
                    if chosen.is_some() {
                        break;
                    }
                }
                if let Some(channel) = chosen {
                    c1 = channel;
                    c2 = channel;
                }
            }
        }
        edges.push(EdgeGeom {
            from: plan.from.clone(),
            to: plan.to.clone(),
            start,
            c1,
            c2,
            end,
            path: Vec::new(),
            back,
            flags: plan.flags,
        });
    }
    edges
}

fn bounds_of(cards: &[Card]) -> Rect {
    if cards.is_empty() {
        Rect {
            x: 0.,
            y: 0.,
            w: 1.,
            h: 1.,
        }
    } else {
        let min_x = cards
            .iter()
            .map(|card| card.rect.x)
            .fold(f32::MAX, f32::min);
        let min_y = cards
            .iter()
            .map(|card| card.rect.y)
            .fold(f32::MAX, f32::min);
        let max_x = cards
            .iter()
            .map(|card| card.rect.right())
            .fold(f32::MIN, f32::max);
        let max_y = cards
            .iter()
            .map(|card| card.rect.bottom())
            .fold(f32::MIN, f32::max);
        Rect {
            x: min_x - MARGIN,
            y: min_y - MARGIN,
            w: max_x - min_x + 2. * MARGIN,
            h: max_y - min_y + 2. * MARGIN,
        }
    }
}

/// Every id `hide` permits: all real nodes (minus connectors when hidden) plus ghosts.
fn all_visible_ids(model: &Model, hide: bool) -> BTreeSet<String> {
    let mut ids: BTreeSet<String> = model
        .nodes
        .iter()
        .filter(|(_, node)| !hide || node.kind != deccy::record::Kind::Connector)
        .map(|(id, _)| id.clone())
        .collect();
    ids.extend(model.ghosts.keys().cloned());
    ids
}

/// The drawable subset of `visible`: known nodes (connectors only when not
/// hidden) and known ghosts. Unknown ids are ignored.
fn visible_ids(model: &Model, hide: bool, visible: &BTreeSet<String>) -> BTreeSet<String> {
    visible
        .iter()
        .filter(|id| {
            model.ghosts.contains_key(*id)
                || model
                    .nodes
                    .get(*id)
                    .is_some_and(|node| !hide || node.kind != deccy::record::Kind::Connector)
        })
        .cloned()
        .collect()
}

/// Plain projection without overrides; kept as part of the pure layout contract.
#[allow(dead_code)]
pub fn layout(model: &Model) -> Layout {
    build_with_visible(
        model,
        &BTreeMap::new(),
        false,
        &all_visible_ids(model, false),
    )
}

fn build_with_visible(
    model: &Model,
    positions: &BTreeMap<String, (f32, f32)>,
    hide: bool,
    visible: &BTreeSet<String>,
) -> Layout {
    let ids = visible_ids(model, hide, visible);
    let sizes: BTreeMap<&str, (f32, f32)> = ids
        .iter()
        .map(|id| (id.as_str(), card_size(model, id)))
        .collect();
    let size_of = |id: &str| sizes[id];
    let plans = if hide {
        condensed_plans(model)
    } else {
        plain_plans(model)
    };

    let mut predecessors: BTreeMap<String, BTreeSet<String>> =
        ids.iter().map(|id| (id.clone(), BTreeSet::new())).collect();
    let mut successors: BTreeMap<String, BTreeSet<String>> =
        ids.iter().map(|id| (id.clone(), BTreeSet::new())).collect();
    let mut pairs: Vec<(String, String)> = Vec::new();
    for plan in &plans {
        if plan.from == plan.to || !ids.contains(&plan.from) || !ids.contains(&plan.to) {
            continue;
        }
        pairs.push((plan.from.clone(), plan.to.clone()));
        successors
            .get_mut(&plan.from)
            .expect("edge source was initialised")
            .insert(plan.to.clone());
        predecessors
            .get_mut(&plan.to)
            .expect("edge target was initialised")
            .insert(plan.from.clone());
    }
    let ranks = rank(&ids, &pairs, &predecessors, &successors);

    let mut layers: BTreeMap<usize, Vec<String>> = BTreeMap::new();
    for id in &ids {
        layers.entry(ranks[id]).or_default().push(id.clone());
    }
    for layer in layers.values_mut() {
        layer.sort();
    }
    let rank_keys: Vec<usize> = layers.keys().copied().collect();
    for pass in 0..4 {
        if pass % 2 == 0 {
            for index in 1..rank_keys.len() {
                reorder_layer(
                    rank_keys[index],
                    rank_keys[index - 1],
                    &mut layers,
                    &predecessors,
                    &successors,
                );
            }
        } else {
            for index in (0..rank_keys.len().saturating_sub(1)).rev() {
                reorder_layer(
                    rank_keys[index],
                    rank_keys[index + 1],
                    &mut layers,
                    &predecessors,
                    &successors,
                );
            }
        }
    }

    fn layer_width(layer: &[String], size_of: &impl Fn(&str) -> (f32, f32)) -> f32 {
        let mut width = 0.;
        for (index, id) in layer.iter().enumerate() {
            if index > 0 {
                width += ROW_DY;
            }
            width += size_of(id.as_str()).0;
        }
        width
    }
    // Top-to-bottom flow: one row per rank, siblings side by side and centred in the widest row.
    let widest = layers
        .values()
        .map(|layer| layer_width(layer, &size_of))
        .fold(0.0_f32, f32::max);
    let mut cards = Vec::new();
    let mut rects: BTreeMap<String, Rect> = BTreeMap::new();
    let mut layer_y = MARGIN;
    for (rank, layer) in &layers {
        let height = layer
            .iter()
            .map(|id| size_of(id.as_str()).1)
            .fold(0.0_f32, f32::max);
        let left = MARGIN + (widest - layer_width(layer, &size_of)) * 0.5;
        let mut x = left;
        for id in layer {
            let (w, h) = size_of(id.as_str());
            let rect = Rect {
                x,
                y: layer_y + (height - h) * 0.5,
                w,
                h,
            };
            rects.insert(id.clone(), rect);
            cards.push(Card {
                id: id.clone(),
                rect,
                rank: *rank,
                ghost: model.ghosts.contains_key(id),
            });
            x += w + ROW_DY;
        }
        layer_y += height + LAYER_DX;
    }

    let edges = route_edges(&plans, &rects, &ranks, hide);
    let bounds = bounds_of(&cards);
    let (cx, cy) = bounds.centre();
    let mut result = Layout {
        cards,
        edges,
        bounds,
        zoom_to_fit: ZoomToFit { centre: (cx, cy) },
        lanes: Vec::new(),
        condensed: hide,
    };
    if !positions.is_empty() {
        for card in &mut result.cards {
            if let Some(&(cx, cy)) = positions.get(&card.id) {
                card.rect.x = cx - card.rect.w * 0.5;
                card.rect.y = cy - card.rect.h * 0.5;
            }
        }
        let rects = result
            .cards
            .iter()
            .map(|card| (card.id.clone(), card.rect))
            .collect();
        let ranks = result
            .cards
            .iter()
            .map(|card| (card.id.clone(), card.rank))
            .collect();
        result.edges = route_edges(&plans, &rects, &ranks, hide);
        result.bounds = bounds_of(&result.cards);
        result.zoom_to_fit.centre = result.bounds.centre();
    }
    result
}

/// Automatic layout with per-card world-centre overrides. Unknown ids are ignored; an empty
/// map returns the automatic layout unchanged.
#[allow(dead_code)] // part of the pure layout contract, exercised by tests
pub fn layout_with(model: &Model, positions: &BTreeMap<String, (f32, f32)>) -> Layout {
    build_with_visible(model, positions, false, &all_visible_ids(model, false))
}

/// Move one already-laid-out card to `centre` without recomputing ranks or
/// routes; the full layout is rebuilt on drag release. In the flow layout the
/// incident edges follow the moved card immediately (matching the geometry a
/// full `layout_with` rebuild would place at that centre); grouped layouts keep
/// their structural routing untouched. Returns false when the card is not in
/// the layout.
pub fn move_card_incremental(layout: &mut Layout, id: &str, centre: (f32, f32)) -> bool {
    let Some(card) = layout.cards.iter_mut().find(|card| card.id == id) else {
        return false;
    };
    card.rect.x = centre.0 - card.rect.w * 0.5;
    card.rect.y = centre.1 - card.rect.h * 0.5;

    // Grouped layouts route through lanes/gutters and are rebuilt on release;
    // only flow layouts (no lanes, no routed polylines) reroute incrementally.
    let flow = layout.lanes.is_empty() && layout.edges.iter().all(|edge| edge.path.is_empty());
    if flow && !layout.edges.is_empty() {
        let rects: BTreeMap<String, Rect> = layout
            .cards
            .iter()
            .map(|card| (card.id.clone(), card.rect))
            .collect();
        let ranks: BTreeMap<String, usize> = layout
            .cards
            .iter()
            .map(|card| (card.id.clone(), card.rank))
            .collect();
        // Reuse the exact full-layout router so a moved card can un-detour or
        // find a new channel for a condensed forward edge just like a rebuild.
        // The existing edges are in plan order, so sibling slots stay aligned.
        let plans: Vec<Plan> = layout
            .edges
            .iter()
            .map(|edge| Plan {
                from: edge.from.clone(),
                to: edge.to.clone(),
                flags: edge.flags,
            })
            .collect();
        let condensed = layout.condensed;
        layout.edges = route_edges(&plans, &rects, &ranks, condensed);
    }

    layout.bounds = bounds_of(&layout.cards);
    layout.zoom_to_fit.centre = layout.bounds.centre();
    true
}

/// Like `layout_with`, but optionally condenses connector chains away.
#[allow(dead_code)] // part of the pure layout contract, exercised by tests
pub fn layout_visible(
    model: &Model,
    positions: &BTreeMap<String, (f32, f32)>,
    hide: bool,
) -> Layout {
    build_with_visible(model, positions, hide, &all_visible_ids(model, hide))
}

/// Project a full arrangement onto `visible` without moving anything that
/// stays: cards keep their `rect`/`rank`/`ghost`, lanes keep their
/// `rect`/`header`/`label` (members filtered, empty lanes dropped), and
/// edges survive only when both endpoints are visible cards. `bounds` and
/// `zoom_to_fit.centre` are recomputed from the visible cards.
#[allow(dead_code)] // part of the pure layout contract, exercised by tests
pub fn filter_layout(full: &Layout, visible: &BTreeSet<String>) -> Layout {
    let cards: Vec<Card> = full
        .cards
        .iter()
        .filter(|card| visible.contains(&card.id))
        .cloned()
        .collect();
    let kept: BTreeSet<&str> = cards.iter().map(|card| card.id.as_str()).collect();
    let edges: Vec<EdgeGeom> = full
        .edges
        .iter()
        .filter(|edge| kept.contains(edge.from.as_str()) && kept.contains(edge.to.as_str()))
        .cloned()
        .collect();
    let lanes: Vec<Lane> = full
        .lanes
        .iter()
        .filter_map(|lane| {
            let members: Vec<String> = lane
                .members
                .iter()
                .filter(|id| kept.contains(id.as_str()))
                .cloned()
                .collect();
            if members.is_empty() {
                None
            } else {
                Some(Lane {
                    kind_type: lane.kind_type.clone(),
                    label: lane.label.clone(),
                    rect: lane.rect,
                    header: lane.header,
                    members,
                })
            }
        })
        .collect();
    let bounds = bounds_of(&cards);
    let centre = bounds.centre();
    Layout {
        cards,
        edges,
        bounds,
        zoom_to_fit: ZoomToFit { centre },
        lanes,
        condensed: full.condensed,
    }
}

/// Flow layout drawing exactly `visible` (manual centres preserved by id).
pub fn layout_visible_with(
    model: &Model,
    positions: &BTreeMap<String, (f32, f32)>,
    hide: bool,
    visible: &BTreeSet<String>,
) -> Layout {
    build_with_visible(model, positions, hide, visible)
}

/// Grouped lanes drawing exactly `visible` (see `layout_by_type`).
pub fn layout_by_type_with_visible(
    model: &Model,
    hide: bool,
    visible: &BTreeSet<String>,
) -> Layout {
    layout_by_type_filtered(model, hide, Some(visible))
}

/// Grouped layout: cards sit in disjoint lanes by exact `kind_type` (named types
/// sorted ascending, the untyped/ghost lane last), while global dependency ranks
/// stay exactly the flow ranks and form aligned horizontal bands across lanes.
/// Edges carry a full orthogonal `path` routed through inter-rank gaps and
/// inter-lane gutters (forward) or around the outside of all lanes (back/cycle).
pub fn layout_by_type(model: &Model, hide: bool) -> Layout {
    layout_by_type_filtered(model, hide, None)
}

fn layout_by_type_filtered(
    model: &Model,
    hide: bool,
    visible: Option<&BTreeSet<String>>,
) -> Layout {
    // Visible ids and edge plans exactly as in the flow layout (hide_connectors
    // condensation happens before grouping, so hidden types leave no lane).
    let (ids, plans) = grouped_ids_and_plans(model, hide, visible);

    let mut predecessors: BTreeMap<String, BTreeSet<String>> =
        ids.iter().map(|id| (id.clone(), BTreeSet::new())).collect();
    let mut successors: BTreeMap<String, BTreeSet<String>> =
        ids.iter().map(|id| (id.clone(), BTreeSet::new())).collect();
    let mut pairs: Vec<(String, String)> = Vec::new();
    for plan in &plans {
        if plan.from == plan.to || !ids.contains(&plan.from) || !ids.contains(&plan.to) {
            continue;
        }
        pairs.push((plan.from.clone(), plan.to.clone()));
        successors
            .get_mut(&plan.from)
            .expect("edge source was initialised")
            .insert(plan.to.clone());
        predecessors
            .get_mut(&plan.to)
            .expect("edge target was initialised")
            .insert(plan.from.clone());
    }
    let ranks = rank(&ids, &pairs, &predecessors, &successors);

    if ids.is_empty() {
        let bounds = bounds_of(&[]);
        let (cx, cy) = bounds.centre();
        return Layout {
            cards: Vec::new(),
            edges: Vec::new(),
            bounds,
            zoom_to_fit: ZoomToFit { centre: (cx, cy) },
            lanes: Vec::new(),
            condensed: hide,
        };
    }

    // Card sizes and grouping keys are fixed for this visible set; precompute
    // them once instead of recomputing per row/edge.
    let sizes: BTreeMap<&str, (f32, f32)> = ids
        .iter()
        .map(|id| (id.as_str(), card_size(model, id)))
        .collect();
    let size_of = |id: &str| sizes[id];
    let is_ghost: BTreeMap<&str, bool> = ids
        .iter()
        .map(|id| (id.as_str(), model.ghosts.contains_key(id)))
        .collect();
    let lane_key_of: BTreeMap<&str, Option<String>> = ids
        .iter()
        .map(|id| {
            let key = if model.ghosts.contains_key(id) {
                None
            } else {
                let kind_type = &model.nodes[id].kind_type;
                if kind_type.trim().is_empty() {
                    None
                } else {
                    Some(kind_type.clone())
                }
            };
            (id.as_str(), key)
        })
        .collect();

    // Lane key per card: ghosts and empty/whitespace-only types are untyped.
    let mut named: BTreeSet<String> = BTreeSet::new();
    let mut has_untyped = false;
    for id in &ids {
        match &lane_key_of[id.as_str()] {
            Some(kind_type) => {
                named.insert(kind_type.clone());
            }
            None => has_untyped = true,
        }
    }
    let mut lane_keys: Vec<Option<String>> = named.into_iter().map(Some).collect();
    if has_untyped {
        lane_keys.push(None);
    }
    let lane_index_by_key: BTreeMap<Option<String>, usize> = lane_keys
        .iter()
        .enumerate()
        .map(|(index, key)| (key.clone(), index))
        .collect();
    // Members per lane, in id order (ids is a BTreeSet).
    let mut lane_members: Vec<Vec<String>> = vec![Vec::new(); lane_keys.len()];
    let mut lane_index_of: BTreeMap<String, usize> = BTreeMap::new();
    for id in &ids {
        let key = lane_key_of[id.as_str()].clone();
        let index = lane_index_by_key[&key];
        lane_members[index].push(id.clone());
        lane_index_of.insert(id.clone(), index);
    }

    // Global rank bands: one horizontal band per rank, aligned across lanes.
    let lane_y = MARGIN;
    let header_y = lane_y + LANE_TOP_PAD;
    let header_bottom = header_y + LANE_HEADER_H;
    let first_band_top = header_bottom + LANE_HEADER_GAP;
    let present_ranks: Vec<usize> = {
        let mut present: BTreeSet<usize> = BTreeSet::new();
        for id in &ids {
            present.insert(ranks[id]);
        }
        present.into_iter().collect()
    };
    let rank_index: BTreeMap<usize, usize> = present_ranks
        .iter()
        .enumerate()
        .map(|(index, rank_value)| (*rank_value, index))
        .collect();
    let mut band_heights: BTreeMap<usize, f32> = BTreeMap::new();
    for id in &ids {
        let height = size_of(id.as_str()).1;
        let entry = band_heights.entry(ranks[id]).or_insert(0.0);
        *entry = entry.max(height);
    }
    let mut band_top: BTreeMap<usize, f32> = BTreeMap::new();
    let mut band_bottom: BTreeMap<usize, f32> = BTreeMap::new();
    {
        let mut cursor = first_band_top;
        for rank_value in &present_ranks {
            let height = band_heights[rank_value];
            band_top.insert(*rank_value, cursor);
            band_bottom.insert(*rank_value, cursor + height);
            cursor += height + LAYER_DX;
        }
    }
    let last_band_bottom = present_ranks
        .iter()
        .map(|rank_value| band_bottom[rank_value])
        .fold(0.0_f32, f32::max);
    let lane_bottom = last_band_bottom + LANE_BOTTOM_PAD;
    let lane_height = lane_bottom - lane_y;
    let gap_above = |rank_value: usize| -> f32 {
        match rank_index.get(&rank_value).copied() {
            Some(0) | None => (header_bottom + band_top[&rank_value]) * 0.5,
            Some(index) => (band_bottom[&present_ranks[index - 1]] + band_top[&rank_value]) * 0.5,
        }
    };
    let gap_below = |rank_value: usize| -> f32 {
        match rank_index.get(&rank_value).copied() {
            Some(index) if index + 1 < present_ranks.len() => {
                (band_bottom[&rank_value] + band_top[&present_ranks[index + 1]]) * 0.5
            }
            _ => lane_bottom + BELOW_LANE_OFFSET,
        }
    };

    // Lane widths: fit the widest same-lane+rank row, plus side padding.
    let mut lane_rects: Vec<Rect> = Vec::with_capacity(lane_keys.len());
    let mut lane_headers: Vec<Rect> = Vec::with_capacity(lane_keys.len());
    {
        let mut cursor_x = MARGIN;
        for members in &lane_members {
            let mut inner = 0.0_f32;
            let mut by_rank: BTreeMap<usize, Vec<&String>> = BTreeMap::new();
            for member in members {
                by_rank.entry(ranks[member]).or_default().push(member);
            }
            for (_, row) in &by_rank {
                let span: f32 = row
                    .iter()
                    .map(|id| size_of(id.as_str()).0)
                    .sum::<f32>()
                    + ROW_DY * row.len().saturating_sub(1) as f32;
                inner = inner.max(span);
            }
            let width = inner + 2. * LANE_PAD_X;
            let rect = Rect {
                x: cursor_x,
                y: lane_y,
                w: width,
                h: lane_height,
            };
            lane_headers.push(Rect {
                x: rect.x + 8.,
                y: header_y,
                w: (rect.w - 16.).max(1.),
                h: LANE_HEADER_H,
            });
            lane_rects.push(rect);
            cursor_x += width + LANE_GUTTER;
        }
    }

    // Cards: within a lane+rank, id order left-to-right; vertically centred in
    // the global rank band so same-rank cards align across lanes.
    let mut rects: BTreeMap<String, Rect> = BTreeMap::new();
    for (lane_index, members) in lane_members.iter().enumerate() {
        let mut by_rank: BTreeMap<usize, Vec<&String>> = BTreeMap::new();
        for member in members {
            by_rank.entry(ranks[member]).or_default().push(member);
        }
        for (rank_value, row) in &by_rank {
            let mut x = lane_rects[lane_index].x + LANE_PAD_X;
            for id in row {
                let (w, h) = size_of(id.as_str());
                let top = band_top[rank_value];
                let band_h = band_bottom[rank_value] - top;
                let rect = Rect {
                    x,
                    y: top + (band_h - h) * 0.5,
                    w,
                    h,
                };
                rects.insert((*id).clone(), rect);
                x += w + ROW_DY;
            }
        }
    }
    let mut cards: Vec<Card> = ids
        .iter()
        .map(|id| Card {
            id: id.clone(),
            rect: rects[id],
            rank: ranks[id],
            ghost: is_ghost[id.as_str()],
        })
        .collect();
    cards.sort_by(|left, right| {
        left.rank
            .cmp(&right.rank)
            .then_with(|| lane_index_of[&left.id].cmp(&lane_index_of[&right.id]))
            .then_with(|| left.id.cmp(&right.id))
    });

    // Edge routing. Forward edges detour through a gutter beside the source lane,
    // travelling only in inter-rank gaps horizontally; back edges loop around the
    // outside (right of every lane). Neither can cross a card interior: horizontal
    // runs lie in gaps / header pad / below the lanes, vertical runs lie at card
    // centres within their own band edge or in gutters/outside the lanes.
    let gutters: Vec<f32> = lane_rects
        .windows(2)
        .map(|pair| (pair[0].right() + pair[1].x) * 0.5)
        .collect();
    let last_lane_right = lane_rects.last().expect("lanes exist").right();
    let mut edges: Vec<EdgeGeom> = Vec::new();
    let mut back_index: usize = 0;
    for plan in &plans {
        let (Some(from), Some(to)) = (rects.get(&plan.from), rects.get(&plan.to)) else {
            continue;
        };
        let start = (from.x + from.w * 0.5, from.bottom());
        let end = (to.x + to.w * 0.5, to.y);
        let from_rank = ranks[&plan.from];
        let to_rank = ranks[&plan.to];
        let back =
            plan.flags.cycle || to_rank <= from_rank || to.y < from.bottom() + BACK_THRESHOLD;
        let channel_x = if back {
            let offset = CHANNEL_OFFSET + 16. * (back_index % 2) as f32;
            back_index += 1;
            last_lane_right + offset
        } else {
            let source_lane = lane_index_of[&plan.from];
            if source_lane + 1 < lane_rects.len() {
                gutters[source_lane]
            } else if source_lane > 0 {
                gutters[source_lane - 1]
            } else {
                lane_rects[0].right() + CHANNEL_OFFSET
            }
        };
        let y1 = gap_below(from_rank);
        let y2 = gap_above(to_rank);
        let mut path: Vec<(f32, f32)> = Vec::new();
        for point in [
            start,
            (start.0, y1),
            (channel_x, y1),
            (channel_x, y2),
            (end.0, y2),
            end,
        ] {
            if path.last() != Some(&point) {
                path.push(point);
            }
        }
        let c1 = path.get(1).copied().unwrap_or(start);
        let c2 = path
            .get(path.len().saturating_sub(2))
            .copied()
            .unwrap_or(end);
        edges.push(EdgeGeom {
            from: plan.from.clone(),
            to: plan.to.clone(),
            start,
            c1,
            c2,
            end,
            path,
            back,
            flags: plan.flags,
        });
    }

    let lanes: Vec<Lane> = lane_keys
        .iter()
        .enumerate()
        .map(|(index, key)| Lane {
            kind_type: key.clone(),
            label: match key {
                Some(kind_type) => kind_type.clone(),
                None => "untyped".to_string(),
            },
            rect: lane_rects[index],
            header: lane_headers[index],
            members: lane_members[index].clone(),
        })
        .collect();

    // Bounds enclose cards, lanes, headers and routed paths, plus a margin.
    let mut min_x = f32::MAX;
    let mut min_y = f32::MAX;
    let mut max_x = f32::MIN;
    let mut max_y = f32::MIN;
    let mut include = |x: f32, y: f32| {
        min_x = min_x.min(x);
        min_y = min_y.min(y);
        max_x = max_x.max(x);
        max_y = max_y.max(y);
    };
    for card in &cards {
        include(card.rect.x, card.rect.y);
        include(card.rect.right(), card.rect.bottom());
    }
    for lane in &lanes {
        include(lane.rect.x, lane.rect.y);
        include(lane.rect.right(), lane.rect.bottom());
        include(lane.header.x, lane.header.y);
        include(lane.header.right(), lane.header.bottom());
    }
    for edge in &edges {
        for point in &edge.path {
            include(point.0, point.1);
        }
    }
    let bounds = Rect {
        x: min_x - MARGIN,
        y: min_y - MARGIN,
        w: max_x - min_x + 2. * MARGIN,
        h: max_y - min_y + 2. * MARGIN,
    };
    let (cx, cy) = bounds.centre();
    Layout {
        cards,
        edges,
        bounds,
        zoom_to_fit: ZoomToFit { centre: (cx, cy) },
        lanes,
        condensed: hide,
    }
}

/// Sort candidate router coordinates and collapse near-duplicates.
fn route_coordinates(mut values: Vec<f32>) -> Vec<f32> {
    values.retain(|value| value.is_finite());
    values.sort_by(|left, right| left.total_cmp(right));
    values.dedup_by(|left, right| (*left - *right).abs() <= 0.01);
    values
}

fn coord_index(values: &[f32], value: f32) -> Option<usize> {
    let mut index = values.partition_point(|candidate| *candidate < value - 0.01);
    while index < values.len() && *values.get(index).unwrap_or(&f32::INFINITY) <= value + 0.01 {
        if (*values.get(index).unwrap_or(&f32::INFINITY) - value).abs() <= 0.01 {
            return Some(index);
        }
        index += 1;
    }
    None
}

#[derive(Clone, Copy)]
struct GridRouteRequest {
    start: usize,
    end: usize,
    back: bool,
}

/// Orthogonal coordinate-grid router with precomputed obstacle-blocked nodes and
/// edges and one BFS per unique request source (plus one from the outside
/// waypoint for back edges), replacing a full-grid BFS per edge.
struct GridRouter<'a> {
    nx: usize,
    ny: usize,
    xs: &'a [f32],
    ys: &'a [f32],
    blocked_node: Vec<bool>,
    blocked_h: Vec<bool>,
    blocked_v: Vec<bool>,
    seen: Vec<u32>,
    parent: Vec<u32>,
    stamp: u32,
    queue: VecDeque<usize>,
}

impl<'a> GridRouter<'a> {
    fn new(xs: &'a [f32], ys: &'a [f32], obstacles: &[Rect]) -> Self {
        let nx = xs.len();
        let ny = ys.len();
        let mut blocked_node = vec![false; nx.saturating_mul(ny)];
        for iy in 0..ny {
            let y = ys[iy];
            let row = iy * nx;
            for rect in obstacles {
                if rect.y < y && y < rect.bottom() {
                    let start = xs.partition_point(|x| *x <= rect.x);
                    let end = xs.partition_point(|x| *x < rect.right());
                    for ix in start..end.min(nx) {
                        blocked_node[row + ix] = true;
                    }
                }
            }
        }
        let mut blocked_h = vec![false; ny.saturating_mul(nx.saturating_sub(1))];
        if nx >= 2 {
            for iy in 0..ny {
                let y = ys[iy];
                let mut diff = vec![0i32; nx];
                for rect in obstacles {
                    if rect.y < y && y < rect.bottom() {
                        let start_ix = xs
                            .partition_point(|x| *x <= rect.x)
                            .saturating_sub(1)
                            .min(nx - 1);
                        let end_ix = xs
                            .partition_point(|x| *x < rect.right())
                            .min(nx - 1);
                        if start_ix < end_ix {
                            diff[start_ix] += 1;
                            diff[end_ix] -= 1;
                        }
                    }
                }
                let row = iy * (nx - 1);
                let mut active = 0i32;
                for ix in 0..(nx - 1) {
                    active += diff[ix];
                    blocked_h[row + ix] = active > 0;
                }
            }
        }
        let mut blocked_v = vec![false; ny.saturating_sub(1).saturating_mul(nx)];
        if ny >= 2 {
            for ix in 0..nx {
                let x = xs[ix];
                let mut diff = vec![0i32; ny];
                for rect in obstacles {
                    if rect.x < x && x < rect.right() {
                        let start_iy = ys
                            .partition_point(|y| *y <= rect.y)
                            .saturating_sub(1)
                            .min(ny - 1);
                        let end_iy = ys
                            .partition_point(|y| *y < rect.bottom())
                            .min(ny - 1);
                        if start_iy < end_iy {
                            diff[start_iy] += 1;
                            diff[end_iy] -= 1;
                        }
                    }
                }
                let mut active = 0i32;
                for iy in 0..(ny - 1) {
                    active += diff[iy];
                    blocked_v[iy * nx + ix] = active > 0;
                }
            }
        }
        let nodes = nx.saturating_mul(ny);
        Self {
            nx,
            ny,
            xs,
            ys,
            blocked_node,
            blocked_h,
            blocked_v,
            seen: vec![0; nodes],
            parent: vec![u32::MAX; nodes],
            stamp: 0,
            queue: VecDeque::new(),
        }
    }

    /// BFS from `start` to every node in `targets` (sorted, deduplicated).
    /// Returns one grid-index path per target, matching the old per-edge BFS
    /// discovery order (left, right, up, down).
    fn bfs_paths(
        &mut self,
        start: usize,
        targets: &[usize],
    ) -> Vec<Option<Vec<(f32, f32)>>> {
        self.stamp = self.stamp.wrapping_add(1);
        if self.stamp == 0 {
            self.seen.fill(0);
            self.stamp = 1;
        }
        let stamp = self.stamp;
        self.seen[start] = stamp;
        self.parent[start] = u32::MAX;
        self.queue.clear();
        let mut remaining = targets.iter().filter(|&&target| target != start).count();
        if remaining > 0 {
            self.queue.push_back(start);
            let nx = self.nx;
            let ny = self.ny;
            while let Some(current) = self.queue.pop_front() {
                let x = current % nx;
                let y = current / nx;
                macro_rules! visit {
                    ($next:expr) => {{
                        let next: usize = $next;
                        if self.seen[next] != stamp && !self.blocked_node[next] {
                            self.seen[next] = stamp;
                            self.parent[next] = current as u32;
                            self.queue.push_back(next);
                            if targets.binary_search(&next).is_ok() {
                                remaining = remaining.saturating_sub(1);
                            }
                        }
                    }};
                }
                if x > 0 && !self.blocked_h[y * (nx - 1) + (x - 1)] {
                    visit!(current - 1);
                }
                if remaining == 0 {
                    break;
                }
                if x + 1 < nx && !self.blocked_h[y * (nx - 1) + x] {
                    visit!(current + 1);
                }
                if remaining == 0 {
                    break;
                }
                if y > 0 && !self.blocked_v[(y - 1) * nx + x] {
                    visit!(current - nx);
                }
                if remaining == 0 {
                    break;
                }
                if y + 1 < ny && !self.blocked_v[y * nx + x] {
                    visit!(current + nx);
                }
                if remaining == 0 {
                    break;
                }
            }
        }
        targets
            .iter()
            .map(|&target| {
                if self.seen[target] != stamp {
                    return None;
                }
                let mut path = Vec::new();
                let mut cursor = target;
                loop {
                    path.push((self.xs[cursor % self.nx], self.ys[cursor / self.nx]));
                    if cursor == start {
                        break;
                    }
                    let parent = self.parent[cursor] as usize;
                    if parent == cursor || parent == u32::MAX as usize {
                        return None;
                    }
                    cursor = parent;
                }
                path.reverse();
                Some(path)
            })
            .collect()
    }
}

struct PendingClusterEdge {
    from: String,
    to: String,
    flags: EdgeFlags,
    start: (f32, f32),
    end: (f32, f32),
    back: bool,
    request: Option<GridRouteRequest>,
}

fn route_cluster_requests(
    router: &mut GridRouter<'_>,
    requests: &[Option<GridRouteRequest>],
    waypoint: usize,
) -> Vec<Option<Vec<(f32, f32)>>> {
    let mut paths: Vec<Option<Vec<(f32, f32)>>> = vec![None; requests.len()];
    let mut groups: BTreeMap<usize, Vec<(usize, usize)>> = BTreeMap::new();
    let mut back_requests: Vec<(usize, usize)> = Vec::new();
    for (index, request) in requests.iter().enumerate() {
        let Some(request) = request else {
            continue;
        };
        let target = if request.back {
            waypoint
        } else {
            request.end
        };
        groups
            .entry(request.start)
            .or_default()
            .push((index, target));
        if request.back {
            back_requests.push((index, request.end));
        }
    }
    for (start, items) in groups {
        let mut targets: Vec<usize> = items.iter().map(|(_, target)| *target).collect();
        targets.sort_unstable();
        targets.dedup();
        let found = router.bfs_paths(start, &targets);
        let by_target: BTreeMap<usize, Option<Vec<(f32, f32)>>> =
            targets.into_iter().zip(found).collect();
        for (index, target) in items {
            paths[index] = by_target.get(&target).cloned().flatten();
        }
    }
    if !back_requests.is_empty() {
        let mut targets: Vec<usize> = back_requests
            .iter()
            .map(|(_, target)| *target)
            .collect();
        targets.sort_unstable();
        targets.dedup();
        let found = router.bfs_paths(waypoint, &targets);
        let by_target: BTreeMap<usize, Option<Vec<(f32, f32)>>> =
            targets.into_iter().zip(found).collect();
        for (index, target) in back_requests {
            let first = paths[index].take();
            let second = by_target.get(&target).cloned().flatten();
            if let (Some(mut first), Some(second)) = (first, second) {
                first.extend(second.into_iter().skip(1));
                paths[index] = Some(first);
            }
        }
    }
    paths
}

fn route_cluster_edges(
    plans: &[Plan],
    rects: &BTreeMap<String, Rect>,
    ranks: &BTreeMap<String, usize>,
    xs: &[f32],
    ys: &[f32],
    obstacles: &[Rect],
    outside: (f32, f32),
) -> Vec<EdgeGeom> {
    let nx = xs.len();
    let waypoint = coord_index(xs, outside.0)
        .zip(coord_index(ys, outside.1))
        .map(|(x, y)| y * nx + x);
    let mut pending: Vec<Option<PendingClusterEdge>> = Vec::with_capacity(plans.len());
    for plan in plans {
        let (Some(from), Some(to)) = (rects.get(&plan.from), rects.get(&plan.to)) else {
            pending.push(None);
            continue;
        };
        let start = (from.x + from.w * 0.5, from.bottom());
        let end = (to.x + to.w * 0.5, to.y);
        let from_rank = ranks[&plan.from];
        let to_rank = ranks[&plan.to];
        let back =
            plan.flags.cycle || to_rank <= from_rank || to.y < from.bottom() + BACK_THRESHOLD;
        let start_idx = coord_index(xs, start.0)
            .zip(coord_index(ys, start.1))
            .map(|(x, y)| y * nx + x);
        let end_idx = coord_index(xs, end.0)
            .zip(coord_index(ys, end.1))
            .map(|(x, y)| y * nx + x);
        let request = match (start_idx, end_idx, waypoint) {
            (Some(start), Some(end), Some(waypoint)) => {
                let _ = waypoint;
                Some(GridRouteRequest { start, end, back })
            }
            _ => None,
        };
        pending.push(Some(PendingClusterEdge {
            from: plan.from.clone(),
            to: plan.to.clone(),
            flags: plan.flags,
            start,
            end,
            back,
            request,
        }));
    }
    let requests: Vec<Option<GridRouteRequest>> =
        pending.iter().map(|item| item.as_ref().and_then(|item| item.request)).collect();
    let mut router = GridRouter::new(xs, ys, obstacles);
    let paths = route_cluster_requests(&mut router, &requests, waypoint.unwrap_or(0));
    let mut edges = Vec::new();
    for (item, path) in pending.into_iter().zip(paths) {
        let Some(item) = item else {
            continue;
        };
        let path = path.unwrap_or_else(|| {
            if item.back {
                vec![
                    item.start,
                    (item.start.0, outside.1),
                    outside,
                    (item.end.0, outside.1),
                    item.end,
                ]
            } else {
                vec![item.start, (item.start.0, item.end.1), item.end]
            }
        });
        let c1 = path.get(1).copied().unwrap_or(item.start);
        let c2 = path
            .get(path.len().saturating_sub(2))
            .copied()
            .unwrap_or(item.end);
        edges.push(EdgeGeom {
            from: item.from,
            to: item.to,
            start: item.start,
            c1,
            c2,
            end: item.end,
            path,
            back: item.back,
            flags: item.flags,
        });
    }
    edges
}

/// Grouped layout as compact per-type clusters tiled in a balanced 2D grid. The
/// visible ids, `kind_type` grouping keys/membership and global dependency `rank`
/// values are exactly the lane projection's; only the geometry differs. Every
/// `Lane` is a bounded box with a reserved header and its members packed in rows by
/// ascending rank then id, and every `EdgeGeom` carries a full orthogonal path.
/// Grouped clusters drawing exactly `visible` (see `layout_by_type_clusters`).
pub fn layout_by_type_clusters_with_visible(
    model: &Model,
    hide: bool,
    visible: &BTreeSet<String>,
) -> Layout {
    layout_by_type_clusters_filtered(model, hide, Some(visible))
}

pub fn layout_by_type_clusters(model: &Model, hide: bool) -> Layout {
    let layout = layout_by_type_clusters_filtered(model, hide, None);
    // The projection is built from Lane records (each with its kind_type and
    // member rank) and routed EdgeGeom arrows, all in the same grouped inputs.
    let lanes: &[Lane] = &layout.lanes;
    let edges: &[EdgeGeom] = &layout.edges;
    debug_assert!(lanes
        .iter()
        .all(|lane| lane.kind_type.as_deref() != Some("")));
    debug_assert!(edges.len() <= layout.cards.len() * layout.cards.len().max(1));
    debug_assert!(layout.cards.iter().all(|card| card.rank < usize::MAX));
    layout
}

fn layout_by_type_clusters_filtered(
    model: &Model,
    hide: bool,
    visible: Option<&BTreeSet<String>>,
) -> Layout {
    // Visible ids and edge plans exactly as in the flow/lane layouts.
    let (ids, plans) = grouped_ids_and_plans(model, hide, visible);

    let mut predecessors: BTreeMap<String, BTreeSet<String>> =
        ids.iter().map(|id| (id.clone(), BTreeSet::new())).collect();
    let mut successors: BTreeMap<String, BTreeSet<String>> =
        ids.iter().map(|id| (id.clone(), BTreeSet::new())).collect();
    let mut pairs: Vec<(String, String)> = Vec::new();
    for plan in &plans {
        if plan.from == plan.to || !ids.contains(&plan.from) || !ids.contains(&plan.to) {
            continue;
        }
        pairs.push((plan.from.clone(), plan.to.clone()));
        successors
            .get_mut(&plan.from)
            .expect("edge source was initialised")
            .insert(plan.to.clone());
        predecessors
            .get_mut(&plan.to)
            .expect("edge target was initialised")
            .insert(plan.from.clone());
    }
    let ranks = rank(&ids, &pairs, &predecessors, &successors);

    if ids.is_empty() {
        let bounds = bounds_of(&[]);
        let (cx, cy) = bounds.centre();
        return Layout {
            cards: Vec::new(),
            edges: Vec::new(),
            bounds,
            zoom_to_fit: ZoomToFit { centre: (cx, cy) },
            lanes: Vec::new(),
            condensed: hide,
        };
    }

    let sizes: BTreeMap<&str, (f32, f32)> = ids
        .iter()
        .map(|id| (id.as_str(), card_size(model, id)))
        .collect();
    let size_of = |id: &str| sizes[id];
    let is_ghost: BTreeMap<&str, bool> = ids
        .iter()
        .map(|id| (id.as_str(), model.ghosts.contains_key(id)))
        .collect();
    // The same grouping key rule as the lane projection: ghosts and
    // empty/whitespace-only kind_type values are untyped.
    let lane_key_of: BTreeMap<&str, Option<String>> = ids
        .iter()
        .map(|id| {
            let key = if model.ghosts.contains_key(id) {
                None
            } else {
                let kind_type = &model.nodes[id].kind_type;
                if kind_type.trim().is_empty() {
                    None
                } else {
                    Some(kind_type.clone())
                }
            };
            (id.as_str(), key)
        })
        .collect();
    let mut named: BTreeSet<String> = BTreeSet::new();
    let mut has_untyped = false;
    for id in &ids {
        match &lane_key_of[id.as_str()] {
            Some(kind_type) => {
                named.insert(kind_type.clone());
            }
            None => has_untyped = true,
        }
    }
    let mut lane_keys: Vec<Option<String>> = named.into_iter().map(Some).collect();
    if has_untyped {
        lane_keys.push(None);
    }
    let lane_index_by_key: BTreeMap<Option<String>, usize> = lane_keys
        .iter()
        .enumerate()
        .map(|(index, key)| (key.clone(), index))
        .collect();
    let mut lane_members: Vec<Vec<String>> = vec![Vec::new(); lane_keys.len()];
    for id in &ids {
        let key = lane_key_of[id.as_str()].clone();
        let index = lane_index_by_key[&key];
        lane_members[index].push(id.clone());
    }

    // Per-cluster rows: ascending rank, then id inside each rank row.
    let rows_by_lane: Vec<Vec<(usize, Vec<String>)>> = lane_members
        .iter()
        .map(|members| {
            let mut by_rank: BTreeMap<usize, Vec<String>> = BTreeMap::new();
            for member in members {
                by_rank
                    .entry(ranks[member])
                    .or_default()
                    .push(member.clone());
            }
            by_rank
                .into_iter()
                .map(|(rank_value, mut row)| {
                    row.sort();
                    (rank_value, row)
                })
                .collect()
        })
        .collect();
    let row_width = |row: &[String]| -> f32 {
        row.iter().map(|id| size_of(id.as_str()).0).sum::<f32>()
            + CLUSTER_CARD_GAP * row.len().saturating_sub(1) as f32
    };
    let row_height = |row: &[String]| -> f32 {
        row.iter()
            .map(|id| size_of(id.as_str()).1)
            .fold(0.0_f32, f32::max)
    };

    let widths: Vec<f32> = rows_by_lane
        .iter()
        .map(|rows| {
            rows.iter()
                .map(|(_, row)| row_width(row))
                .fold(0.0_f32, f32::max)
                + 2. * CLUSTER_PAD
        })
        .collect();
    let heights: Vec<f32> = rows_by_lane
        .iter()
        .map(|rows| {
            let content: f32 = rows.iter().map(|(_, row)| row_height(row)).sum::<f32>()
                + CLUSTER_ROW_GAP * rows.len().saturating_sub(1) as f32;
            CLUSTER_HEADER_TOP + LANE_HEADER_H + CLUSTER_HEADER_GAP + content + LANE_BOTTOM_PAD
        })
        .collect();

    // Balanced 2D grid: ceil(sqrt(n)) columns, row-major in lane-key order.
    let count = lane_keys.len();
    let columns = ((count as f32).sqrt().ceil() as usize).max(1);
    let row_count = count.div_ceil(columns);
    let mut column_widths = vec![0.0_f32; columns];
    for (index, width) in widths.iter().enumerate() {
        let column = index % columns;
        column_widths[column] = column_widths[column].max(*width);
    }
    let mut column_x = vec![0.0_f32; columns];
    let mut cursor_x = MARGIN;
    for (column, width) in column_widths.iter().enumerate() {
        column_x[column] = cursor_x;
        cursor_x += width + CLUSTER_GRID_GAP_X;
    }
    let mut row_heights = vec![0.0_f32; row_count];
    for (index, height) in heights.iter().enumerate() {
        let row = index / columns;
        row_heights[row] = row_heights[row].max(*height);
    }
    let mut row_y = vec![0.0_f32; row_count];
    let mut cursor_y = MARGIN;
    for (row, height) in row_heights.iter().enumerate() {
        row_y[row] = cursor_y;
        cursor_y += height + CLUSTER_GRID_GAP_Y;
    }

    let mut lanes: Vec<Lane> = Vec::with_capacity(count);
    let mut cards: Vec<Card> = Vec::new();
    let mut rects: BTreeMap<String, Rect> = BTreeMap::new();
    for (index, key) in lane_keys.iter().enumerate() {
        let rect = Rect {
            x: column_x[index % columns],
            y: row_y[index / columns],
            w: widths[index],
            h: heights[index],
        };
        let header = Rect {
            x: rect.x + 8.,
            y: rect.y + CLUSTER_HEADER_TOP,
            w: (rect.w - 16.).max(1.),
            h: LANE_HEADER_H,
        };
        let mut member_y = header.bottom() + CLUSTER_HEADER_GAP;
        for (_, row) in &rows_by_lane[index] {
            let height = row_height(row);
            let mut member_x = rect.x + CLUSTER_PAD;
            for id in row {
                let (w, h) = size_of(id.as_str());
                let card_rect = Rect {
                    x: member_x,
                    y: member_y,
                    w,
                    h,
                };
                rects.insert(id.clone(), card_rect);
                cards.push(Card {
                    id: id.clone(),
                    rect: card_rect,
                    rank: ranks[id],
                    ghost: is_ghost[id.as_str()],
                });
                member_x += w + CLUSTER_CARD_GAP;
            }
            member_y += height + CLUSTER_ROW_GAP;
        }
        lanes.push(Lane {
            kind_type: key.clone(),
            label: match key {
                Some(kind_type) => kind_type.clone(),
                None => "untyped".to_string(),
            },
            rect,
            header,
            members: lane_members[index].clone(),
        });
    }
    cards.sort_by(|left, right| {
        left.rank
            .cmp(&right.rank)
            .then_with(|| left.id.cmp(&right.id))
    });

    // Orthogonal routing grid: card boundaries plus clearances, with guaranteed
    // outside corridors for back/cycle edges.
    let lane_min_x = lanes
        .iter()
        .map(|lane| lane.rect.x)
        .fold(f32::MAX, f32::min);
    let lane_min_y = lanes
        .iter()
        .map(|lane| lane.rect.y)
        .fold(f32::MAX, f32::min);
    let lane_max_x = lanes
        .iter()
        .map(|lane| lane.rect.right())
        .fold(f32::MIN, f32::max);
    let lane_max_y = lanes
        .iter()
        .map(|lane| lane.rect.bottom())
        .fold(f32::MIN, f32::max);
    let outside_x = lane_max_x + 2. * ROUTE_GAP;
    let outside_y = (lane_min_y + lane_max_y) * 0.5;
    let mut xs = vec![lane_min_x - 2. * ROUTE_GAP, outside_x];
    let mut ys = vec![
        lane_min_y - 2. * ROUTE_GAP,
        outside_y,
        lane_max_y + 2. * ROUTE_GAP,
    ];
    for card in &cards {
        let rect = card.rect;
        xs.extend([
            rect.x - ROUTE_GAP,
            rect.x,
            rect.x + rect.w * 0.5,
            rect.right(),
            rect.right() + ROUTE_GAP,
        ]);
        ys.extend([
            rect.y - ROUTE_GAP,
            rect.y,
            rect.y + rect.h * 0.5,
            rect.bottom(),
            rect.bottom() + ROUTE_GAP,
        ]);
    }
    let xs = route_coordinates(xs);
    let ys = route_coordinates(ys);
    let obstacles: Vec<Rect> = cards.iter().map(|card| card.rect).collect();

    let edges: Vec<EdgeGeom> = route_cluster_edges(
        &plans,
        &rects,
        &ranks,
        &xs,
        &ys,
        &obstacles,
        (outside_x, outside_y),
    );

    // Bounds cover cards, clusters, headers and every routed path, plus a margin.
    let mut min_x = f32::MAX;
    let mut min_y = f32::MAX;
    let mut max_x = f32::MIN;
    let mut max_y = f32::MIN;
    let mut include = |x: f32, y: f32| {
        min_x = min_x.min(x);
        min_y = min_y.min(y);
        max_x = max_x.max(x);
        max_y = max_y.max(y);
    };
    for card in &cards {
        include(card.rect.x, card.rect.y);
        include(card.rect.right(), card.rect.bottom());
    }
    for lane in &lanes {
        include(lane.rect.x, lane.rect.y);
        include(lane.rect.right(), lane.rect.bottom());
        include(lane.header.x, lane.header.y);
        include(lane.header.right(), lane.header.bottom());
    }
    for edge in &edges {
        for point in &edge.path {
            include(point.0, point.1);
        }
    }
    let bounds = Rect {
        x: min_x - MARGIN,
        y: min_y - MARGIN,
        w: max_x - min_x + 2. * MARGIN,
        h: max_y - min_y + 2. * MARGIN,
    };
    let (cx, cy) = bounds.centre();
    Layout {
        cards,
        edges,
        bounds,
        zoom_to_fit: ZoomToFit { centre: (cx, cy) },
        lanes,
        condensed: hide,
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};

    use crate::model::{Badness, Counts, End, Ghost, PinRow, VisEdge, VisNode};

    use super::*;

    fn id(letter: char) -> String {
        letter.to_string().repeat(32)
    }

    fn right(rect: &Rect) -> f32 {
        rect.x + rect.w
    }

    fn bottom(rect: &Rect) -> f32 {
        rect.y + rect.h
    }

    fn overlaps(left: &Rect, right: &Rect) -> bool {
        left.x < right.x + right.w
            && right.x < left.x + left.w
            && left.y < right.y + right.h
            && right.y < left.y + left.h
    }

    fn decision_card(id: &str) -> VisNode {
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

    fn pin_row(target: &str) -> PinRow {
        PinRow {
            target: target.to_string(),
            at: "0".repeat(64),
            stale: None,
            unpinned: false,
            dangling: false,
        }
    }

    fn connector_card(id: &str, head: &[&str], tail: &[&str]) -> VisNode {
        let mut node = decision_card(id);
        node.kind = deccy::record::Kind::Connector;
        node.kind_type = "non-contradiction".to_string();
        node.head = head.iter().map(|target| pin_row(target)).collect();
        node.tail = tail.iter().map(|target| pin_row(target)).collect();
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

    fn model(nodes: Vec<VisNode>, edges: Vec<VisEdge>, ghosts: Vec<Ghost>) -> Model {
        Model {
            root: std::path::PathBuf::from("/unused"),
            vcs: deccy::vcs::Backend::None,
            nodes: nodes
                .into_iter()
                .map(|node| (node.id.clone(), node))
                .collect(),
            order: Vec::new(),
            edges,
            ghosts: ghosts
                .into_iter()
                .map(|ghost| (ghost.id.clone(), ghost))
                .collect(),
            findings: Vec::new(),
            counts: Counts::default(),
            conflicts: crate::conflicts::ConflictState::NoVcs,
        }
    }

    fn rank_of(result: &Layout, id: &str) -> usize {
        result
            .cards
            .iter()
            .find(|card| card.id == id)
            .unwrap_or_else(|| panic!("no card for {id}: {:#?}", result.cards))
            .rank
    }

    fn rect_of(result: &Layout, id: &str) -> Rect {
        result
            .cards
            .iter()
            .find(|card| card.id == id)
            .unwrap_or_else(|| panic!("no card for {id}: {:#?}", result.cards))
            .rect
    }

    // ---- helpers for the grouped-by-type contract (Stage A) ----

    fn typed_decision(id: &str, kind_type: &str) -> VisNode {
        let mut node = decision_card(id);
        node.kind_type = kind_type.to_string();
        node
    }

    fn typed_connector(id: &str, kind_type: &str, head: &[&str], tail: &[&str]) -> VisNode {
        let mut node = connector_card(id, head, tail);
        node.kind_type = kind_type.to_string();
        node
    }

    fn lane_of<'a>(result: &'a Layout, id: &str) -> &'a Lane {
        result
            .lanes
            .iter()
            .find(|lane| lane.members.iter().any(|member| member == id))
            .unwrap_or_else(|| panic!("no lane contains {id}: {:#?}", result.lanes))
    }

    /// The lane key a card must land in: ghosts and empty/whitespace-only types are
    /// untyped (`None`); every other type is its exact, case-sensitive `kind_type`.
    fn expected_lane_key(model: &Model, card: &Card) -> Option<String> {
        if card.ghost {
            return None;
        }
        let node = model
            .nodes
            .get(&card.id)
            .unwrap_or_else(|| panic!("card {} has no node or ghost in the model", card.id));
        if node.kind_type.trim().is_empty() {
            None
        } else {
            Some(node.kind_type.clone())
        }
    }

    fn contains_rect(outer: &Rect, inner: &Rect) -> bool {
        let eps = 0.01;
        outer.x <= inner.x + eps
            && outer.y <= inner.y + eps
            && outer.x + outer.w + eps >= inner.x + inner.w
            && outer.y + outer.h + eps >= inner.y + inner.h
    }

    fn point_in_rect(point: (f32, f32), rect: &Rect) -> bool {
        let eps = 0.01;
        point.0 >= rect.x - eps
            && point.0 <= rect.x + rect.w + eps
            && point.1 >= rect.y - eps
            && point.1 <= rect.y + rect.h + eps
    }

    /// True when segment `p`--`q` passes through the strict interior of `rect`
    /// (touching an edge or a corner does not count). Liang--Barsky clipping
    /// against a rect inset by a hair, so endpoint contact is not a crossing.
    fn segment_crosses_card_interior(p: (f32, f32), q: (f32, f32), rect: &Rect) -> bool {
        let inset = Rect {
            x: rect.x + 0.001,
            y: rect.y + 0.001,
            w: rect.w - 0.002,
            h: rect.h - 0.002,
        };
        if inset.w <= 0.0 || inset.h <= 0.0 {
            return false;
        }
        let dx = q.0 - p.0;
        let dy = q.1 - p.1;
        let mut t0 = 0.0_f32;
        let mut t1 = 1.0_f32;
        for (a, b) in [
            (-dx, p.0 - inset.x),
            (dx, inset.x + inset.w - p.0),
            (-dy, p.1 - inset.y),
            (dy, inset.y + inset.h - p.1),
        ] {
            if a.abs() <= f32::EPSILON {
                if b < 0.0 {
                    return false;
                }
            } else {
                let t = b / a;
                if a < 0.0 {
                    t0 = t0.max(t);
                } else {
                    t1 = t1.min(t);
                }
                if t0 > t1 {
                    return false;
                }
            }
        }
        t1 - t0 > 1e-4
    }

    fn path_crosses_card(path: &[(f32, f32)], rect: &Rect) -> bool {
        path.windows(2)
            .any(|pair| segment_crosses_card_interior(pair[0], pair[1], rect))
    }

    /// A rich grouped fixture: a cross-type chain (ghost -> alpha -> beta -> alpha,
    /// plus a long alpha->alpha edge), a capitalised type, and an untyped decision.
    fn rich_grouped_model() -> (Model, BTreeMap<&'static str, String>) {
        let ids: BTreeMap<&'static str, String> = BTreeMap::from([
            ("alpha_src", id('z')),
            ("beta_mid", id('y')),
            ("alpha_target", id('x')),
            ("beta_side", id('w')),
            ("ghost", id('t')),
            ("untyped", id('u')),
            ("capital", id('s')),
        ]);
        let ghost_id = ids["ghost"].clone();
        let input = model(
            vec![
                typed_decision(&ids["alpha_src"], "alpha"),
                typed_decision(&ids["beta_mid"], "beta"),
                typed_decision(&ids["alpha_target"], "alpha"),
                typed_decision(&ids["beta_side"], "beta"),
                typed_decision(&ids["untyped"], ""),
                typed_decision(&ids["capital"], "Alpha"),
            ],
            vec![
                edge(&ghost_id, &ids["alpha_src"]),
                edge(&ids["alpha_src"], &ids["beta_mid"]),
                edge(&ids["alpha_src"], &ids["beta_side"]),
                edge(&ids["beta_mid"], &ids["alpha_target"]),
                edge(&ids["alpha_src"], &ids["alpha_target"]),
            ],
            vec![Ghost {
                id: ghost_id.clone(),
                short: ghost_id[..8].to_string(),
                pinned_by: vec![ids["alpha_src"].clone()],
            }],
        );
        (input, ids)
    }

    /// Every invariant the grouped layout promises, checked geometrically (no
    /// pixel constants): lane ordering/labelling, containment of each card in
    /// exactly its type lane, disjoint columns with gutters, reserved headers,
    /// global rank rows aligned across lanes, id order within a lane+rank,
    /// bounds/zoom accounting, and orthogonal edge paths that never cross a card.
    fn assert_grouped_invariants(input: &Model, result: &Layout, hide: bool) {
        // Visible card ids: hidden connectors are excluded first.
        let mut expected_cards: BTreeSet<String> = input
            .nodes
            .iter()
            .filter(|(_, node)| !hide || node.kind != deccy::record::Kind::Connector)
            .map(|(card_id, _)| card_id.clone())
            .collect();
        expected_cards.extend(input.ghosts.keys().cloned());
        let actual_cards: BTreeSet<String> =
            result.cards.iter().map(|card| card.id.clone()).collect();
        assert_eq!(
            actual_cards, expected_cards,
            "grouped cards must be exactly the visible nodes plus ghosts: {:#?}",
            result.cards
        );
        assert_eq!(
            result.cards.len(),
            expected_cards.len(),
            "every visible node/ghost gets exactly one card: {:#?}",
            result.cards
        );

        // --- Lane order, labels, uniqueness ---
        let mut previous_named: Option<&str> = None;
        let mut seen_none = false;
        for (index, lane) in result.lanes.iter().enumerate() {
            assert!(
                !lane.members.is_empty(),
                "lane {index} {:?} must not be empty",
                lane.kind_type
            );
            match &lane.kind_type {
                Some(kind_type) => {
                    assert!(
                        !seen_none,
                        "named lane {kind_type:?} must not follow the untyped lane"
                    );
                    assert_eq!(
                        lane.label, *kind_type,
                        "named lane label must be the exact type string"
                    );
                    if let Some(previous) = previous_named {
                        assert!(
                            previous < kind_type.as_str(),
                            "named lanes must be sorted by exact string ascending: {previous:?} then {kind_type:?}"
                        );
                    }
                    previous_named = Some(kind_type.as_str());
                    assert!(
                        !kind_type.trim().is_empty(),
                        "a whitespace-only type belongs in the untyped lane, not {kind_type:?}"
                    );
                }
                None => {
                    assert!(!seen_none, "there must be a single shared untyped lane");
                    seen_none = true;
                    assert_eq!(
                        lane.label, "untyped",
                        "the None lane must be labelled exactly \"untyped\""
                    );
                }
            }
        }

        // --- Disjoint columns with a gutter, in lane order ---
        for pair in result.lanes.windows(2) {
            let (left, right) = (&pair[0].rect, &pair[1].rect);
            assert!(
                left.x + left.w < right.x,
                "lanes must be disjoint columns with a positive gutter: {left:?} then {right:?}"
            );
        }
        for lane in &result.lanes {
            assert!(
                lane.rect.w > 0.0 && lane.rect.h > 0.0,
                "lane rect must have area: {:?}",
                lane.rect
            );
            assert!(
                contains_rect(&lane.rect, &lane.header),
                "header {:?} must be inside its lane rect {:?}",
                lane.header,
                lane.rect
            );
            assert!(
                lane.header.w > 0.0 && lane.header.h > 0.0,
                "header band must have area: {:?}",
                lane.header
            );
            for card in &result.cards {
                assert!(
                    !overlaps(&lane.header, &card.rect),
                    "header {:?} of lane {:?} must never overlap card {} {:?}",
                    lane.header,
                    lane.kind_type,
                    card.id,
                    card.rect
                );
            }
        }

        // --- Membership and containment: each card in exactly its type lane ---
        let mut membership: BTreeMap<String, usize> = BTreeMap::new();
        for lane in &result.lanes {
            let mut lane_members: BTreeSet<String> = BTreeSet::new();
            for member in &lane.members {
                assert!(
                    lane_members.insert(member.clone()),
                    "lane {:?} lists {member} twice",
                    lane.kind_type
                );
                *membership.entry(member.clone()).or_insert(0) += 1;
            }
        }
        assert_eq!(
            membership.keys().cloned().collect::<BTreeSet<_>>(),
            expected_cards,
            "lane members must cover exactly the cards: {:#?}",
            result.lanes
        );
        assert!(
            membership.values().all(|count| *count == 1),
            "each card must be in exactly one lane: {membership:?}"
        );
        for card in &result.cards {
            let lane = lane_of(result, &card.id);
            assert_eq!(
                lane.kind_type,
                expected_lane_key(input, card),
                "card {} must sit in the lane for its exact type",
                card.id
            );
            assert!(
                contains_rect(&lane.rect, &card.rect),
                "card {} {:?} must lie inside its lane {:?}: {:#?}",
                card.id,
                card.rect,
                lane.kind_type,
                lane.rect
            );
            assert!(
                card.rect.y + 0.01 >= lane.header.y + lane.header.h,
                "card {} must start below its lane's reserved header {:?}: {:?}",
                card.id,
                lane.header,
                card.rect
            );
        }

        // --- No two cards overlap ---
        for (index, left) in result.cards.iter().enumerate() {
            for other in result.cards.iter().skip(index + 1) {
                assert!(
                    !overlaps(&left.rect, &other.rect),
                    "cards {} and {} overlap: {:?} / {:?}",
                    left.id,
                    other.id,
                    left.rect,
                    other.rect
                );
            }
        }

        // --- Global rank rows: bands disjoint and ordered top-to-bottom across
        //     lanes; same-rank cards in different lanes share a row band. ---
        let mut by_rank: BTreeMap<usize, Vec<&Card>> = BTreeMap::new();
        for card in &result.cards {
            by_rank.entry(card.rank).or_default().push(card);
        }
        let mut previous_band: Option<(usize, f32)> = None;
        for (rank, cards) in &by_rank {
            let band_top = cards
                .iter()
                .map(|card| card.rect.y)
                .fold(f32::MAX, f32::min);
            let band_bottom = cards
                .iter()
                .map(|card| card.rect.y + card.rect.h)
                .fold(f32::MIN, f32::max);
            if let Some((previous_rank, previous_bottom)) = previous_band {
                assert!(
                    previous_bottom <= band_top + 0.01,
                    "rank rows must be disjoint and ordered: rank {previous_rank} bottom {previous_bottom} vs rank {rank} top {band_top}"
                );
            }
            previous_band = Some((*rank, band_bottom));
            for pair in cards.windows(2) {
                let (a, b) = (pair[0], pair[1]);
                if lane_of(result, &a.id).kind_type != lane_of(result, &b.id).kind_type {
                    let overlap_top = a.rect.y.max(b.rect.y);
                    let overlap_bottom = (a.rect.y + a.rect.h).min(b.rect.y + b.rect.h);
                    assert!(
                        overlap_top < overlap_bottom,
                        "same-rank cards {} and {} in different lanes must share the aligned rank row: {:?} / {:?}",
                        a.id, b.id, a.rect, b.rect
                    );
                }
            }
        }

        // --- Within a lane+rank, cards follow id order left-to-right; lane width
        //     fits the widest same-type rank row it contains. ---
        for lane in &result.lanes {
            let mut lane_ranks: BTreeMap<usize, Vec<&Card>> = BTreeMap::new();
            for member in &lane.members {
                let card = result
                    .cards
                    .iter()
                    .find(|card| &card.id == member)
                    .expect("lane member has a card");
                lane_ranks.entry(card.rank).or_default().push(card);
            }
            for (rank, mut cards) in lane_ranks {
                cards.sort_by(|a, b| a.id.cmp(&b.id));
                for pair in cards.windows(2) {
                    assert!(
                        pair[0].rect.x + pair[0].rect.w <= pair[1].rect.x + 0.01,
                        "lane {:?} rank {rank}: cards must follow id order left-to-right: {} {:?} then {} {:?}",
                        lane.kind_type, pair[0].id, pair[0].rect, pair[1].id, pair[1].rect
                    );
                }
                let span_left = cards
                    .iter()
                    .map(|card| card.rect.x)
                    .fold(f32::MAX, f32::min);
                let span_right = cards
                    .iter()
                    .map(|card| card.rect.x + card.rect.w)
                    .fold(f32::MIN, f32::max);
                assert!(
                    lane.rect.w + 0.01 >= span_right - span_left,
                    "lane {:?} width {} must fit its widest rank row span {} (rank {rank})",
                    lane.kind_type,
                    lane.rect.w,
                    span_right - span_left
                );
            }
        }

        // --- Bounds include cards, lanes and headers; zoom centre is bounds centre ---
        for card in &result.cards {
            assert!(
                contains_rect(&result.bounds, &card.rect),
                "bounds {:?} must contain card {} {:?}",
                result.bounds,
                card.id,
                card.rect
            );
        }
        for lane in &result.lanes {
            assert!(
                contains_rect(&result.bounds, &lane.rect),
                "bounds {:?} must contain lane rect {:?}",
                result.bounds,
                lane.rect
            );
            assert!(
                contains_rect(&result.bounds, &lane.header),
                "bounds {:?} must contain lane header {:?}",
                result.bounds,
                lane.header
            );
        }
        assert_eq!(
            result.zoom_to_fit.centre,
            result.bounds.centre(),
            "zoom_to_fit.centre must equal bounds.centre()"
        );

        // --- Edge paths: endpoints, orthogonality, no card crossing, back loops ---
        for line in &result.edges {
            let from = rect_of(result, &line.from);
            let to = rect_of(result, &line.to);
            let expected_start = (from.x + from.w * 0.5, from.y + from.h);
            let expected_end = (to.x + to.w * 0.5, to.y);
            assert!(
                (line.start.0 - expected_start.0).abs() <= 0.01
                    && (line.start.1 - expected_start.1).abs() <= 0.01,
                "grouped edge {} -> {} must start at the source bottom centre {:?}: {:?}",
                line.from,
                line.to,
                expected_start,
                line.start
            );
            assert!(
                (line.end.0 - expected_end.0).abs() <= 0.01
                    && (line.end.1 - expected_end.1).abs() <= 0.01,
                "grouped edge {} -> {} must end at the target top centre {:?}: {:?}",
                line.from,
                line.to,
                expected_end,
                line.end
            );
            assert!(
                line.path.len() >= 2,
                "grouped edge {} -> {} must carry a full polyline including start and end: {:?}",
                line.from,
                line.to,
                line.path
            );
            let first = line.path.first().copied().expect("non-empty path");
            let last = line.path.last().copied().expect("non-empty path");
            assert!(
                (first.0 - line.start.0).abs() <= 0.01 && (first.1 - line.start.1).abs() <= 0.01,
                "path of {} -> {} must begin exactly at start {:?}: first {:?}",
                line.from,
                line.to,
                line.start,
                first
            );
            assert!(
                (last.0 - line.end.0).abs() <= 0.01 && (last.1 - line.end.1).abs() <= 0.01,
                "path of {} -> {} must finish exactly at end {:?}: last {:?}",
                line.from,
                line.to,
                line.end,
                last
            );
            for pair in line.path.windows(2) {
                let (p, q) = (pair[0], pair[1]);
                assert!(
                    (p.0 - q.0).abs() <= 0.01 || (p.1 - q.1).abs() <= 0.01,
                    "grouped edge {} -> {} path segment {:?} -> {:?} must be orthogonal",
                    line.from,
                    line.to,
                    p,
                    q
                );
            }
            for card in &result.cards {
                assert!(
                    !path_crosses_card(&line.path, &card.rect),
                    "grouped edge {} -> {} path must not cross the interior of card {} {:?}: path {:?}",
                    line.from, line.to, card.id, card.rect, line.path
                );
            }
            if line.back {
                let loops_outside =
                    line.path[1..line.path.len().saturating_sub(1)]
                        .iter()
                        .any(|point| {
                            result
                                .lanes
                                .iter()
                                .all(|lane| !point_in_rect(*point, &lane.rect))
                        });
                assert!(
                    loops_outside,
                    "back edge {} -> {} must loop outside all lane rectangles: path {:?} lanes {:?}",
                    line.from, line.to, line.path, result.lanes
                );
            } else {
                assert!(
                    rank_of(result, &line.from) < rank_of(result, &line.to),
                    "forward grouped edge {} -> {} must go from a lower rank to a higher rank",
                    line.from,
                    line.to
                );
            }
        }
    }

    #[test]
    fn chain_ranks_follow_pin_direction_and_both_edges_exist() {
        let a = id('z');
        let x = id('y');
        let b = id('w');
        let input = model(
            vec![
                decision_card(&a),
                connector_card(&x, &[&a], &[]),
                decision_card(&b),
            ],
            vec![edge(&a, &x), edge(&x, &b)],
            Vec::new(),
        );

        let result = layout(&input);
        let rank_a = rank_of(&result, &a);
        let rank_x = rank_of(&result, &x);
        let rank_b = rank_of(&result, &b);
        assert!(
            rank_a < rank_x && rank_x < rank_b,
            "ranks should be {a} < {x} < {b}, got {rank_a}, {rank_x}, {rank_b}"
        );
        assert!(
            result
                .edges
                .iter()
                .any(|line| line.from == a && line.to == x),
            "missing edge {a} -> {x}: {:#?}",
            result.edges
        );
        assert!(
            result
                .edges
                .iter()
                .any(|line| line.from == x && line.to == b),
            "missing edge {x} -> {b}: {:#?}",
            result.edges
        );
    }

    #[test]
    fn fan_in_and_fan_out_cards_are_unique_ranks_increase_and_layer_order_is_deterministic() {
        let d1 = id('z');
        let d2 = id('y');
        let d3 = id('x');
        let c1 = id('w');
        let c2 = id('v');
        let input = model(
            vec![
                decision_card(&d1),
                decision_card(&d2),
                decision_card(&d3),
                connector_card(&c1, &[&d1, &d2], &[]),
                connector_card(&c2, &[&c1, &d3], &[]),
            ],
            vec![
                edge(&d1, &c1),
                edge(&d2, &c1),
                edge(&c1, &c2),
                edge(&d3, &c2),
            ],
            Vec::new(),
        );

        let result = layout(&input);
        assert_eq!(
            result.cards.len(),
            5,
            "every node needs exactly one card: {:#?}",
            result.cards
        );
        let mut seen = BTreeMap::new();
        for card in &result.cards {
            *seen.entry(card.id.clone()).or_insert(0usize) += 1;
        }
        assert!(
            seen.values().all(|count| *count == 1),
            "duplicate cards: {seen:#?}"
        );
        for line in &result.edges {
            if !line.back {
                let from = rank_of(&result, &line.from);
                let to = rank_of(&result, &line.to);
                assert!(
                    from < to,
                    "non-back edge {} -> {} has ranks {from} >= {to}",
                    line.from,
                    line.to
                );
            }
        }
        let mut layers: BTreeMap<usize, Vec<&Card>> = BTreeMap::new();
        for card in &result.cards {
            layers.entry(card.rank).or_default().push(card);
        }
        for (rank, cards) in &layers {
            let mut xs: Vec<(String, f32)> = cards
                .iter()
                .map(|card| (card.id.clone(), card.rect.x))
                .collect();
            xs.sort_by(|left, right| left.0.cmp(&right.0));
            for pair in xs.windows(2) {
                assert!(
                    pair[0].1 != pair[1].1,
                    "layer {rank} gives {} and {} the same x",
                    pair[0].0,
                    pair[1].0
                );
            }
        }
    }

    #[test]
    fn cycle_terminates_with_all_three_cards_and_back_or_ordered_edges() {
        let x = id('z');
        let y = id('y');
        let z = id('w');
        let input = model(
            vec![
                connector_card(&x, &[&y], &[]),
                connector_card(&y, &[&x], &[]),
                decision_card(&z),
            ],
            vec![edge(&x, &y), edge(&y, &x)],
            Vec::new(),
        );

        let result = layout(&input);
        for node in [&x, &y, &z] {
            assert!(
                result.cards.iter().any(|card| card.id == *node),
                "cycle layout lost card {node}: {:#?}",
                result.cards
            );
        }
        assert_eq!(
            result.edges.len(),
            2,
            "both cycle edges should be drawn: {:#?}",
            result.edges
        );
        for line in &result.edges {
            if !line.back {
                assert!(
                    rank_of(&result, &line.from) < rank_of(&result, &line.to),
                    "non-back edge {} -> {} violates rank order",
                    line.from,
                    line.to
                );
            }
        }
    }

    #[test]
    fn no_two_card_rects_overlap_including_ghosts() {
        let a = id('z');
        let b = id('y');
        let connector = id('x');
        let ghost_id = id('w');
        let ghost = Ghost {
            id: ghost_id.clone(),
            short: ghost_id[..8].to_string(),
            pinned_by: vec![connector.clone()],
        };
        let input = model(
            vec![
                decision_card(&a),
                decision_card(&b),
                connector_card(&connector, &[&a], &[&b]),
            ],
            vec![
                edge(&a, &connector),
                edge(&b, &connector),
                edge(&ghost_id, &connector),
            ],
            vec![ghost],
        );

        let result = layout(&input);
        assert_eq!(
            result.cards.len(),
            4,
            "three nodes plus a ghost: {:#?}",
            result.cards
        );
        for (index, left) in result.cards.iter().enumerate() {
            for other in result.cards.iter().skip(index + 1) {
                assert!(
                    !overlaps(&left.rect, &other.rect),
                    "cards {} and {} overlap: {:?} / {:?}",
                    left.id,
                    other.id,
                    left.rect,
                    other.rect
                );
            }
        }
        assert!(
            result
                .cards
                .iter()
                .any(|card| card.ghost && card.id == ghost_id),
            "the ghost needs its own card: {:#?}",
            result.cards
        );
    }

    #[test]
    fn layout_flows_top_to_bottom_complete() {
        let a = id('z');
        let x = id('y');
        let b = id('x');
        let input = model(
            vec![
                decision_card(&a),
                connector_card(&x, &[&a], &[]),
                decision_card(&b),
            ],
            vec![edge(&a, &x), edge(&x, &b)],
            Vec::new(),
        );

        let result = layout(&input);
        let rank_a = rank_of(&result, &a);
        let rank_x = rank_of(&result, &x);
        let rank_b = rank_of(&result, &b);
        assert!(
            rank_a < rank_x && rank_x < rank_b,
            "ranks should increase {rank_a} < {rank_x} < {rank_b}: {:#?}",
            result.cards
        );
        let rect_a = rect_of(&result, &a);
        let rect_x = rect_of(&result, &x);
        let rect_b = rect_of(&result, &b);
        assert!(
            rect_a.y < rect_x.y && rect_x.y < rect_b.y,
            "ranks should sit lower as they increase: {:?} / {:?} / {:?}",
            rect_a,
            rect_x,
            rect_b
        );
        let centre_x = |rect: Rect| rect.x + rect.w * 0.5;
        for (node, rect) in [(&a, rect_a), (&x, rect_x), (&b, rect_b)] {
            assert!(
                (centre_x(rect) - centre_x(rect_a)).abs() <= 2.0,
                "{node} is not in the same column as {a}: {rect:?} / {rect_a:?}"
            );
        }
        assert_eq!(
            result.edges.len(),
            2,
            "both chain edges exist: {:#?}",
            result.edges
        );
        for line in &result.edges {
            let from = rect_of(&result, &line.from);
            let to = rect_of(&result, &line.to);
            assert!(
                (line.start.0 - (from.x + from.w * 0.5)).abs() <= 2.0
                    && (line.start.1 - bottom(&from)).abs() <= 2.0,
                "edge {} -> {} does not leave {}'s bottom centre: {:?} / {:?}",
                line.from,
                line.to,
                line.from,
                line.start,
                from
            );
            assert!(
                (line.end.0 - (to.x + to.w * 0.5)).abs() <= 2.0 && (line.end.1 - to.y).abs() <= 2.0,
                "edge {} -> {} does not enter {}'s top centre: {:?} / {:?}",
                line.from,
                line.to,
                line.to,
                line.end,
                to
            );
        }

        let x = id('y');
        let y = id('w');
        let cycle = model(
            vec![
                connector_card(&x, &[&y], &[]),
                connector_card(&y, &[&x], &[]),
            ],
            vec![edge(&x, &y), edge(&y, &x)],
            Vec::new(),
        );
        let result = layout(&cycle);
        assert_eq!(
            result.edges.len(),
            2,
            "both cycle edges exist: {:#?}",
            result.edges
        );
        for line in &result.edges {
            if line.back {
                assert!(
                    (line.c1.0 - line.start.0).abs() >= BACK_BASE - 0.5,
                    "back edge needs a visible horizontal offset: {line:?}"
                );
            }
        }
    }

    #[test]
    fn edge_endpoints_touch_cards_and_forward_control_points_advance() {
        let a = id('z');
        let connector = id('y');
        let b = id('x');
        let input = model(
            vec![
                decision_card(&a),
                connector_card(&connector, &[&a], &[]),
                decision_card(&b),
            ],
            vec![edge(&a, &connector), edge(&connector, &b)],
            Vec::new(),
        );

        let result = layout(&input);
        assert_eq!(result.edges.len(), 2, "edges: {:#?}", result.edges);
        for line in &result.edges {
            let from = rect_of(&result, &line.from);
            let to = rect_of(&result, &line.to);
            assert!(
                (line.start.1 - bottom(&from)).abs() <= 2.0
                    && line.start.0 >= from.x - 2.0
                    && line.start.0 <= right(&from) + 2.0,
                "start {:?} is not on the bottom edge of {:?}",
                line.start,
                from
            );
            assert!(
                (line.end.1 - to.y).abs() <= 2.0
                    && line.end.0 >= to.x - 2.0
                    && line.end.0 <= right(&to) + 2.0,
                "end {:?} is not on the top edge of {:?}",
                line.end,
                to
            );
            assert!(
                result.cards.iter().any(|card| card.id == line.from)
                    && result.cards.iter().any(|card| card.id == line.to),
                "edge {} -> {} references a card that does not exist",
                line.from,
                line.to
            );
            if !line.back {
                assert!(
                    line.c1.1 > line.start.1,
                    "forward edge {} -> {} has c1.y <= start.y: {:?}",
                    line.from,
                    line.to,
                    line
                );
            }
        }
    }

    #[test]
    fn layout_is_byte_identical_across_runs() {
        let a = id('z');
        let b = id('y');
        let connector = id('x');
        let input = model(
            vec![
                decision_card(&a),
                decision_card(&b),
                connector_card(&connector, &[&a, &b], &[]),
            ],
            vec![edge(&a, &connector), edge(&b, &connector)],
            Vec::new(),
        );

        let snapshot = |result: &Layout| {
            result
                .cards
                .iter()
                .map(|card| {
                    (
                        card.id.clone(),
                        card.rect.x.to_bits(),
                        card.rect.y.to_bits(),
                        card.rect.w.to_bits(),
                        card.rect.h.to_bits(),
                    )
                })
                .collect::<Vec<_>>()
        };
        let first = snapshot(&layout(&input));
        let second = snapshot(&layout(&input));
        assert_eq!(
            first, second,
            "layout must be deterministic: {first:#?} / {second:#?}"
        );
    }

    #[test]
    fn bounds_contain_every_card_including_ghosts() {
        let a = id('z');
        let connector = id('y');
        let ghost_id = id('x');
        let input = model(
            vec![decision_card(&a), connector_card(&connector, &[&a], &[])],
            vec![edge(&a, &connector), edge(&ghost_id, &connector)],
            vec![Ghost {
                id: ghost_id.clone(),
                short: ghost_id[..8].to_string(),
                pinned_by: vec![connector.clone()],
            }],
        );

        let result = layout(&input);
        for card in &result.cards {
            let rect = card.rect;
            assert!(
                result.bounds.x <= rect.x && result.bounds.y <= rect.y,
                "bounds {:?} do not contain {}'s origin {:?}",
                result.bounds,
                card.id,
                (rect.x, rect.y)
            );
            assert!(
                right(&result.bounds) >= right(&rect) && bottom(&result.bounds) >= bottom(&rect),
                "bounds {:?} do not contain {}'s far corner {:?}",
                result.bounds,
                card.id,
                (right(&rect), bottom(&rect))
            );
        }
    }

    #[test]
    fn wide_fan_in_has_no_overlaps_and_byte_identical_geometry() {
        let connector = id('n');
        let sources: Vec<String> = ('o'..='z').rev().map(id).collect();
        assert_eq!(sources.len(), 12, "wide fan-in fixture");
        let mut nodes: Vec<VisNode> = sources.iter().map(|source| decision_card(source)).collect();
        nodes.push(connector_card(
            &connector,
            &[],
            &sources.iter().map(String::as_str).collect::<Vec<_>>(),
        ));
        let input = model(
            nodes,
            sources
                .iter()
                .map(|source| edge(source, &connector))
                .collect(),
            Vec::new(),
        );

        let first = layout(&input);
        assert_eq!(first.cards.len(), 13, "cards: {:#?}", first.cards);
        assert_eq!(first.edges.len(), 12, "edges: {:#?}", first.edges);
        for (index, left) in first.cards.iter().enumerate() {
            for other in first.cards.iter().skip(index + 1) {
                assert!(
                    !overlaps(&left.rect, &other.rect),
                    "cards {} and {} overlap: {:?} / {:?}",
                    left.id,
                    other.id,
                    left.rect,
                    other.rect
                );
            }
        }
        let target = rect_of(&first, &connector);
        for line in &first.edges {
            assert!(
                (line.end.1 - target.y).abs() <= 2.0,
                "fan-in edge from {} misses the connector top: {:?}",
                line.from,
                line.end
            );
        }
        let snapshot = |result: &Layout| {
            (
                result
                    .cards
                    .iter()
                    .map(|card| {
                        (
                            card.id.clone(),
                            card.rank,
                            card.rect.x.to_bits(),
                            card.rect.y.to_bits(),
                            card.rect.w.to_bits(),
                            card.rect.h.to_bits(),
                        )
                    })
                    .collect::<Vec<_>>(),
                result
                    .edges
                    .iter()
                    .map(|line| {
                        (
                            line.from.clone(),
                            line.to.clone(),
                            line.start.0.to_bits(),
                            line.start.1.to_bits(),
                            line.c1.1.to_bits(),
                            line.c2.1.to_bits(),
                            line.end.1.to_bits(),
                            line.back,
                        )
                    })
                    .collect::<Vec<_>>(),
            )
        };
        assert_eq!(
            snapshot(&first),
            snapshot(&layout(&input)),
            "wide fan-in must be deterministic"
        );
    }

    #[test]
    fn two_layer_cycle_loops_visibly_without_overlap_and_is_deterministic() {
        let x = id('z');
        let y = id('y');
        let input = model(
            vec![
                connector_card(&x, &[&y], &[]),
                connector_card(&y, &[&x], &[]),
            ],
            vec![edge(&x, &y), edge(&y, &x)],
            Vec::new(),
        );

        let first = layout(&input);
        assert_eq!(first.cards.len(), 2, "cards: {:#?}", first.cards);
        assert!(!overlaps(&first.cards[0].rect, &first.cards[1].rect));
        assert_eq!(first.edges.len(), 2);
        let mut offsets = Vec::new();
        for line in &first.edges {
            assert!(line.back, "cycle edge must be a back edge: {line:?}");
            assert!(
                (line.c1.0 - line.start.0).abs() >= BACK_BASE,
                "back edge needs a visible horizontal offset: {line:?}"
            );
            offsets.push(line.c1.0.to_bits());
        }
        offsets.sort();
        assert_ne!(
            offsets[0], offsets[1],
            "sibling back edges need distinct offsets"
        );
        let snapshot = |result: &Layout| {
            (
                result
                    .cards
                    .iter()
                    .map(|card| (card.id.clone(), card.rank, card.rect.y.to_bits()))
                    .collect::<Vec<_>>(),
                result
                    .edges
                    .iter()
                    .map(|line| (line.from.clone(), line.to.clone(), line.c1.1.to_bits()))
                    .collect::<Vec<_>>(),
            )
        };
        assert_eq!(
            snapshot(&first),
            snapshot(&layout(&input)),
            "cycle layout must be deterministic"
        );
    }

    #[test]
    fn layout_with_places_cards_at_given_world_centres() {
        let a = id('z');
        let connector = id('y');
        let b = id('x');
        let input = model(
            vec![
                decision_card(&a),
                connector_card(&connector, &[&a], &[]),
                decision_card(&b),
            ],
            vec![edge(&a, &connector), edge(&connector, &b)],
            Vec::new(),
        );
        let plain = layout(&input);
        let mut positions = BTreeMap::new();
        positions.insert(connector.clone(), (700.0, 120.0));

        let moved = layout_with(&input, &positions);
        let original = rect_of(&plain, &connector);
        let target = rect_of(&moved, &connector);
        assert_eq!(
            target.centre(),
            (700.0, 120.0),
            "the override is a world centre, not a corner: {target:?}"
        );
        assert_eq!(
            (target.w, target.h),
            (original.w, original.h),
            "moving a card must preserve its size: {original:?} -> {target:?}"
        );
        for node in [&a, &b] {
            assert_eq!(
                rect_of(&moved, node),
                rect_of(&plain, node),
                "only the overridden card may move; {node} changed"
            );
        }
    }

    #[test]
    fn layout_with_reroutes_edges_to_the_moved_card() {
        let a = id('z');
        let connector = id('y');
        let b = id('x');
        let input = model(
            vec![
                decision_card(&a),
                connector_card(&connector, &[&a], &[]),
                decision_card(&b),
            ],
            vec![edge(&a, &connector), edge(&connector, &b), edge(&a, &b)],
            Vec::new(),
        );
        let plain = layout(&input);
        let mut positions = BTreeMap::new();
        positions.insert(connector.clone(), (700.0, 120.0));

        let moved = layout_with(&input, &positions);
        let rect = rect_of(&moved, &connector);
        let incoming = moved
            .edges
            .iter()
            .find(|line| line.from == a && line.to == connector)
            .expect("incoming edge to the moved card");
        let outgoing = moved
            .edges
            .iter()
            .find(|line| line.from == connector && line.to == b)
            .expect("outgoing edge from the moved card");
        assert_eq!(
            incoming.end,
            (rect.x + rect.w * 0.5, rect.y),
            "incoming edge must land on the moved card's top edge: {incoming:?} / {rect:?}"
        );
        assert_eq!(
            outgoing.start,
            (rect.x + rect.w * 0.5, rect.bottom()),
            "outgoing edge must leave the moved card's bottom edge: {outgoing:?} / {rect:?}"
        );
        let plain_incoming = plain
            .edges
            .iter()
            .find(|line| line.from == a && line.to == connector)
            .expect("plain incoming edge");
        assert_ne!(
            incoming.end, plain_incoming.end,
            "the move must actually reroute the incoming endpoint"
        );
        let untouched = moved
            .edges
            .iter()
            .find(|line| line.from == a && line.to == b)
            .expect("edge between unmoved cards");
        let plain_untouched = plain
            .edges
            .iter()
            .find(|line| line.from == a && line.to == b)
            .expect("plain edge between unmoved cards");
        assert_eq!(
            untouched, plain_untouched,
            "edges unrelated to the moved card must stay byte-identical"
        );
    }

    #[test]
    fn layout_with_empty_positions_is_the_plain_layout() {
        let a = id('z');
        let connector = id('y');
        let input = model(
            vec![decision_card(&a), connector_card(&connector, &[&a], &[])],
            vec![edge(&a, &connector)],
            Vec::new(),
        );
        assert_eq!(
            layout_with(&input, &BTreeMap::new()),
            layout(&input),
            "an empty override map must be exactly the automatic layout"
        );
    }

    #[test]
    fn layout_with_ignores_unknown_ids() {
        let a = id('z');
        let connector = id('y');
        let input = model(
            vec![decision_card(&a), connector_card(&connector, &[&a], &[])],
            vec![edge(&a, &connector)],
            Vec::new(),
        );
        let mut positions = BTreeMap::new();
        positions.insert("not-a-card".to_string(), (999.0, -999.0));
        positions.insert(id('q'), (123.0, 456.0));
        assert_eq!(
            layout_with(&input, &positions),
            layout(&input),
            "overrides for absent ids must be ignored, not create or move cards"
        );
    }

    #[test]
    fn layout_with_moves_ghosts_and_updates_bounds() {
        let a = id('z');
        let ghost_id = id('y');
        let input = model(
            vec![decision_card(&a)],
            vec![edge(&ghost_id, &a)],
            vec![Ghost {
                id: ghost_id.clone(),
                short: ghost_id[..8].to_string(),
                pinned_by: vec![a.clone()],
            }],
        );
        let plain = layout(&input);
        let mut positions = BTreeMap::new();
        positions.insert(ghost_id.clone(), (700.0, 120.0));

        let moved = layout_with(&input, &positions);
        let rect = rect_of(&moved, &ghost_id);
        assert_eq!(
            rect.centre(),
            (700.0, 120.0),
            "a ghost must honour overrides too: {rect:?}"
        );
        assert_eq!(
            (rect.w, rect.h),
            (rect_of(&plain, &ghost_id).w, rect_of(&plain, &ghost_id).h),
            "moving a ghost must preserve the ghost card size"
        );
        assert!(
            moved.bounds.x <= rect.x
                && moved.bounds.y <= rect.y
                && right(&moved.bounds) >= right(&rect)
                && bottom(&moved.bounds) >= bottom(&rect),
            "bounds {:?} must contain the moved ghost {:?}",
            moved.bounds,
            rect
        );
        assert_eq!(
            moved.zoom_to_fit.centre,
            moved.bounds.centre(),
            "zoom-to-fit centre must follow the new bounds"
        );
    }

    #[test]
    fn layout_visible_condenses_connector_chains() {
        let a = id('z');
        let connector = id('y');
        let b = id('x');
        let mut stale_hop = edge(&connector, &b);
        stale_hop.stale = true;
        let input = model(
            vec![
                decision_card(&a),
                connector_card(&connector, &[&b], &[&a]),
                decision_card(&b),
            ],
            vec![edge(&a, &connector), stale_hop],
            Vec::new(),
        );

        let hidden = layout_visible(&input, &BTreeMap::new(), true);
        let cards: std::collections::BTreeSet<String> =
            hidden.cards.iter().map(|card| card.id.clone()).collect();
        assert_eq!(
            cards,
            std::collections::BTreeSet::from([a.clone(), b.clone()]),
            "only the two decisions may remain: {:#?}",
            hidden.cards
        );
        assert_eq!(
            hidden.edges.len(),
            1,
            "one condensed arrow: {:#?}",
            hidden.edges
        );
        let line = &hidden.edges[0];
        assert_eq!(
            (line.from.as_str(), line.to.as_str()),
            (a.as_str(), b.as_str())
        );
        let from = rect_of(&hidden, &a);
        let to = rect_of(&hidden, &b);
        assert_eq!(
            line.start,
            (from.x + from.w * 0.5, from.bottom()),
            "start on A.bottom"
        );
        assert_eq!(line.end, (to.x + to.w * 0.5, to.y), "end on B.top");
        assert!(
            line.flags.stale,
            "the stale hop's flag must survive: {line:?}"
        );
    }

    #[test]
    fn layout_visible_fans_out_through_shared_connectors() {
        let a1 = id('z');
        let a2 = id('y');
        let connector = id('x');
        let b = id('w');
        let input = model(
            vec![
                decision_card(&a1),
                decision_card(&a2),
                connector_card(&connector, &[&b], &[&a1, &a2]),
                decision_card(&b),
            ],
            vec![
                edge(&a1, &connector),
                edge(&a2, &connector),
                edge(&connector, &b),
            ],
            Vec::new(),
        );

        let hidden = layout_visible(&input, &BTreeMap::new(), true);
        assert!(hidden.cards.iter().all(|card| card.id != connector));
        assert_eq!(
            hidden.edges.len(),
            2,
            "two premises, two arrows: {:#?}",
            hidden.edges
        );
        let pairs: std::collections::BTreeSet<(String, String)> = hidden
            .edges
            .iter()
            .map(|line| (line.from.clone(), line.to.clone()))
            .collect();
        assert_eq!(
            pairs,
            std::collections::BTreeSet::from([(a1.clone(), b.clone()), (a2.clone(), b.clone()),]),
            "shared connector must fan out without collapsing distinct premises"
        );
        assert_eq!(pairs.len(), hidden.edges.len(), "no duplicate pairs");
    }

    #[test]
    fn layout_visible_keeps_direct_edges_ghosts_and_ignores_dangling_connectors() {
        let a = id('z');
        let b = id('y');
        let premise = id('x');
        let connector = id('w');
        let no_tail = id('v');
        let ghost_id = id('u');
        let input = model(
            vec![
                decision_card(&a),
                decision_card(&b),
                decision_card(&premise),
                connector_card(&connector, &[&ghost_id], &[&premise]),
                connector_card(&no_tail, &[&b], &[]),
            ],
            vec![
                edge(&a, &b),
                edge(&premise, &connector),
                edge(&connector, &ghost_id),
                edge(&no_tail, &b),
            ],
            vec![Ghost {
                id: ghost_id.clone(),
                short: ghost_id[..8].to_string(),
                pinned_by: vec![connector.clone()],
            }],
        );

        let hidden = layout_visible(&input, &BTreeMap::new(), true);
        let cards: std::collections::BTreeSet<String> =
            hidden.cards.iter().map(|card| card.id.clone()).collect();
        assert_eq!(
            cards,
            std::collections::BTreeSet::from([
                a.clone(),
                b.clone(),
                premise.clone(),
                ghost_id.clone(),
            ]),
            "connectors go; the ghost stays: {:#?}",
            hidden.cards
        );
        assert!(
            hidden
                .cards
                .iter()
                .any(|card| card.id == ghost_id && card.ghost),
            "the ghost card must be kept"
        );
        let pairs: std::collections::BTreeSet<(String, String)> = hidden
            .edges
            .iter()
            .map(|line| (line.from.clone(), line.to.clone()))
            .collect();
        assert_eq!(
            pairs,
            std::collections::BTreeSet::from([
                (a.clone(), b.clone()),
                (premise.clone(), ghost_id.clone()),
            ]),
            "direct and premise-to-ghost arrows only: {:#?}",
            hidden.edges
        );
        assert!(
            pairs
                .iter()
                .all(|(from, to)| from != &no_tail && to != &no_tail),
            "a connector with no tail has no premise to condense from"
        );
    }

    #[test]
    fn layout_visible_dedupes_multi_hop_connector_paths() {
        let a = id('z');
        let c1 = id('y');
        let c2 = id('x');
        let b = id('w');
        let mut first = edge(&a, &c1);
        first.stale = true;
        let mut second = edge(&c1, &c2);
        second.unpinned = true;
        let mut third = edge(&c2, &b);
        third.dangling = true;
        third.cycle = true;
        let input = model(
            vec![
                decision_card(&a),
                connector_card(&c1, &[], &[]),
                connector_card(&c2, &[&b], &[]),
                decision_card(&b),
            ],
            vec![first, second, third],
            Vec::new(),
        );

        let hidden = layout_visible(&input, &BTreeMap::new(), true);
        assert_eq!(
            hidden.edges.len(),
            1,
            "three hops collapse to one: {:#?}",
            hidden.edges
        );
        let line = &hidden.edges[0];
        assert_eq!(
            (line.from.as_str(), line.to.as_str()),
            (a.as_str(), b.as_str())
        );
        let expected = EdgeFlags {
            stale: true,
            unpinned: true,
            dangling: true,
            cycle: true,
        };
        assert_eq!(
            line.flags, expected,
            "flags must OR across every hop: {line:?}"
        );
        assert_eq!(
            line.flags,
            line.flags | EdgeFlags::default(),
            "BitOr with Default is identity"
        );
        let union = EdgeFlags {
            stale: true,
            ..Default::default()
        } | EdgeFlags {
            cycle: true,
            ..Default::default()
        };
        assert_eq!(
            union,
            EdgeFlags {
                stale: true,
                cycle: true,
                ..Default::default()
            }
        );
    }

    #[test]
    fn layout_visible_off_is_layout_with() {
        let a = id('z');
        let connector = id('y');
        let b = id('x');
        let input = model(
            vec![
                decision_card(&a),
                connector_card(&connector, &[&b], &[&a]),
                decision_card(&b),
            ],
            vec![edge(&a, &connector), edge(&connector, &b)],
            Vec::new(),
        );
        let mut positions = BTreeMap::new();
        positions.insert(connector.clone(), (700.0, 120.0));
        positions.insert(a.clone(), (240.0, 80.0));
        assert!(!positions.is_empty(), "the fixture needs real overrides");
        assert_eq!(
            layout_visible(&input, &positions, false),
            layout_with(&input, &positions)
        );
    }

    #[test]
    fn vertical_routing_is_deterministic_and_rows_are_centred() {
        let connector = id('n');
        let ghost_id = id('m');
        let sources: Vec<String> = ('o'..='z').rev().map(id).collect();
        let mut nodes: Vec<VisNode> = sources.iter().map(|source| decision_card(source)).collect();
        nodes.push(connector_card(
            &connector,
            &[],
            &sources.iter().map(String::as_str).collect::<Vec<_>>(),
        ));
        let fan = model(
            nodes,
            sources
                .iter()
                .map(|source| edge(source, &connector))
                .chain(std::iter::once(edge(&ghost_id, &connector)))
                .collect(),
            vec![Ghost {
                id: ghost_id.clone(),
                short: ghost_id[..8].to_string(),
                pinned_by: vec![connector.clone()],
            }],
        );
        let x = id('z');
        let y = id('y');
        let cycle = model(
            vec![connector_card(&x, &[], &[]), connector_card(&y, &[], &[])],
            vec![edge(&x, &y), edge(&y, &x)],
            Vec::new(),
        );
        for input in [&fan, &cycle] {
            let first = layout(input);
            let second = layout(input);
            let snapshot = |result: &Layout| {
                result
                    .edges
                    .iter()
                    .map(|line| {
                        (
                            line.from.clone(),
                            line.to.clone(),
                            line.start.0.to_bits(),
                            line.start.1.to_bits(),
                            line.c1.0.to_bits(),
                            line.c1.1.to_bits(),
                            line.c2.0.to_bits(),
                            line.c2.1.to_bits(),
                            line.end.0.to_bits(),
                            line.end.1.to_bits(),
                            line.back,
                        )
                    })
                    .collect::<Vec<_>>()
            };
            assert_eq!(
                snapshot(&first),
                snapshot(&second),
                "every routing coordinate must be byte-identical: {:#?}",
                first.edges
            );
            for line in &first.edges {
                let from = rect_of(&first, &line.from);
                let to = rect_of(&first, &line.to);
                assert_eq!(line.start, (from.x + from.w * 0.5, from.bottom()));
                assert_eq!(line.end, (to.x + to.w * 0.5, to.y));
                let mid = (line.start.1 + line.end.1) * 0.5;
                assert!(
                    (line.c1.1 - mid).abs() <= 0.001 && (line.c2.1 - mid).abs() <= 0.001,
                    "controls must sit at the vertical midpoint: {line:?}"
                );
                let direction = line.end.1 - line.start.1;
                assert!(
                    (line.c1.1 - line.start.1) * direction >= 0.0
                        && (line.end.1 - line.c1.1) * direction >= 0.0,
                    "routing must be monotone in y: {line:?}"
                );
                if !line.back {
                    assert_eq!(line.c1.0, line.start.0);
                    assert_eq!(line.c2.0, line.end.0);
                }
            }
            let mut ranks: BTreeMap<usize, Vec<&Card>> = BTreeMap::new();
            for card in &first.cards {
                assert!(
                    first.bounds.x <= card.rect.x
                        && first.bounds.y <= card.rect.y
                        && right(&first.bounds) >= right(&card.rect)
                        && bottom(&first.bounds) >= bottom(&card.rect),
                    "bounds {:?} miss {} {:?}",
                    first.bounds,
                    card.id,
                    card.rect
                );
                ranks.entry(card.rank).or_default().push(card);
            }
            for (rank, cards) in &ranks {
                let left = cards
                    .iter()
                    .map(|card| card.rect.x)
                    .fold(f32::MAX, f32::min);
                let right_edge = cards
                    .iter()
                    .map(|card| right(&card.rect))
                    .fold(f32::MIN, f32::max);
                assert!(
                    ((left + right_edge) * 0.5 - first.bounds.centre().0).abs() <= 0.001,
                    "rank {rank} row [{left}, {right_edge}] is not centred in {:?}",
                    first.bounds
                );
            }
        }
    }
    /// Guard for the rendered-height bug report ("nodes grow taller when anything is
    /// dragged/clicked"): inserting and repeatedly updating manual drag positions must
    /// never change any card's size. Pure layout heights are constants, so this passes
    /// today and pins that the growth cannot come from here.
    #[test]
    fn repeated_drag_position_updates_never_change_card_sizes() {
        let decision = id('z');
        let connector = id('y');
        let conclusion = id('x');
        let ghost_id = id('w');
        let input = model(
            vec![
                decision_card(&decision),
                connector_card(&connector, &[&decision], &[]),
                decision_card(&conclusion),
            ],
            vec![
                edge(&decision, &connector),
                edge(&connector, &conclusion),
                edge(&ghost_id, &decision),
            ],
            vec![Ghost {
                id: ghost_id.clone(),
                short: ghost_id[..8].to_string(),
                pinned_by: vec![decision.clone()],
            }],
        );
        let plain = layout_visible(&input, &BTreeMap::new(), false);
        let plain_sizes: BTreeMap<String, (f32, f32)> = plain
            .cards
            .iter()
            .map(|card| (card.id.clone(), (card.rect.w, card.rect.h)))
            .collect();
        assert_eq!(plain_sizes[&decision], (DECISION_W, DECISION_H));
        assert_eq!(plain_sizes[&connector], (CONNECTOR_W, CONNECTOR_H));
        assert_eq!(plain_sizes[&ghost_id], (GHOST_W, GHOST_H));

        let mut positions: BTreeMap<String, (f32, f32)> = BTreeMap::new();
        for step in 0..25 {
            // Simulate successive drag moves of every card, as mouse-move handlers do.
            for card_id in [&decision, &connector, &conclusion, &ghost_id] {
                positions.insert(
                    card_id.clone(),
                    (300. + step as f32 * 7., 200. + step as f32 * 3.),
                );
            }
            let moved = layout_visible(&input, &positions, false);
            for card in &moved.cards {
                assert_eq!(
                    (card.rect.w, card.rect.h),
                    plain_sizes[&card.id],
                    "drag step {step} resized {}: {:?}",
                    card.id,
                    card.rect
                );
            }
        }
    }

    #[test]
    fn flow_layouts_have_no_lanes_and_no_edge_paths() {
        let (input, _ids) = rich_grouped_model();
        let mut positions = BTreeMap::new();
        positions.insert(id('z'), (700.0, 120.0));
        for (name, result) in [
            ("layout", layout(&input)),
            ("layout_with(empty)", layout_with(&input, &BTreeMap::new())),
            ("layout_with(positions)", layout_with(&input, &positions)),
            (
                "layout_visible(false)",
                layout_visible(&input, &positions, false),
            ),
            (
                "layout_visible(true)",
                layout_visible(&input, &BTreeMap::new(), true),
            ),
        ] {
            assert!(
                result.lanes.is_empty(),
                "{name} is a flow layout and must have lanes == []: {:#?}",
                result.lanes
            );
            for line in &result.edges {
                assert!(
                    line.path.is_empty(),
                    "{name} edge {} -> {} must have path == [] in flow layout: {:?}",
                    line.from,
                    line.to,
                    line.path
                );
            }
            assert_eq!(
                result.zoom_to_fit.centre,
                result.bounds.centre(),
                "{name} zoom centre"
            );
        }
    }

    #[test]
    fn grouped_lanes_sort_named_types_case_sensitively_then_untyped_last() {
        let beta = id('z');
        let beta_connector = id('y');
        let beta_trailing_space = id('x');
        let alpha = id('w');
        let capital_alpha = id('v');
        let empty = id('u');
        let whitespace = id('t');
        let ghost_id = id('s');
        let input = model(
            vec![
                typed_decision(&beta, "beta"),
                typed_connector(&beta_connector, "beta", &[], &[]),
                // Exact-string grouping: "beta " is a different type from "beta".
                typed_decision(&beta_trailing_space, "beta "),
                typed_decision(&alpha, "alpha"),
                typed_decision(&capital_alpha, "Alpha"),
                typed_decision(&empty, ""),
                typed_decision(&whitespace, " \t "),
            ],
            Vec::new(),
            vec![Ghost {
                id: ghost_id.clone(),
                short: ghost_id[..8].to_string(),
                pinned_by: vec![beta.clone()],
            }],
        );

        let result = layout_by_type(&input, false);
        assert_grouped_invariants(&input, &result, false);
        let keys: Vec<Option<String>> = result
            .lanes
            .iter()
            .map(|lane| lane.kind_type.clone())
            .collect();
        assert_eq!(
            keys,
            vec![
                Some("Alpha".to_string()),
                Some("alpha".to_string()),
                Some("beta".to_string()),
                Some("beta ".to_string()),
                None,
            ],
            "named types sort by exact string ascending (case-sensitive), None last: {:#?}",
            result.lanes
        );
        let labels: Vec<String> = result.lanes.iter().map(|lane| lane.label.clone()).collect();
        assert_eq!(labels, vec!["Alpha", "alpha", "beta", "beta ", "untyped"]);
        // Decisions and connectors of the same type share a lane; empty,
        // whitespace-only and ghost cards share the single untyped lane.
        let beta_lane = lane_of(&result, &beta);
        assert_eq!(beta_lane.kind_type.as_deref(), Some("beta"));
        assert!(
            beta_lane.members.contains(&beta_connector),
            "a connector groups with decisions of its exact type: {:#?}",
            beta_lane.members
        );
        let untyped = lane_of(&result, &ghost_id);
        assert_eq!(untyped.kind_type, None);
        for member in [&empty, &whitespace, &ghost_id] {
            assert!(
                untyped.members.contains(member),
                "{member} must be in the untyped lane: {:#?}",
                untyped.members
            );
        }
    }

    #[test]
    fn grouped_headers_are_reserved_inside_lanes_and_bounds_cover_lanes() {
        let (input, _ids) = rich_grouped_model();
        let result = layout_by_type(&input, false);
        assert_grouped_invariants(&input, &result, false);
        assert!(
            !result.lanes.is_empty(),
            "grouped layout must produce lanes"
        );
        for lane in &result.lanes {
            assert!(
                lane.header.h > 0.0,
                "header of {:?} must reserve vertical space: {:?}",
                lane.kind_type,
                lane.header
            );
            assert!(
                contains_rect(&lane.rect, &lane.header),
                "header inside lane rect: {:?} / {:?}",
                lane.header,
                lane.rect
            );
            assert!(
                contains_rect(&result.bounds, &lane.header),
                "bounds must include header {:?}",
                lane.header
            );
            assert!(
                contains_rect(&result.bounds, &lane.rect),
                "bounds must include lane rect {:?}",
                lane.rect
            );
            for member in &lane.members {
                let card_rect = rect_of(&result, member);
                assert!(
                    card_rect.y >= lane.header.y + lane.header.h - 0.01,
                    "member {member} {:?} must sit below the reserved header {:?}",
                    card_rect,
                    lane.header
                );
                assert!(
                    !overlaps(&lane.header, &card_rect),
                    "header must not overlap member {member}"
                );
            }
        }
        assert_eq!(
            result.zoom_to_fit.centre,
            result.bounds.centre(),
            "grouped zoom-to-fit centre equals bounds centre"
        );
    }

    #[test]
    fn grouped_rank_rows_are_global_and_aligned_across_lanes() {
        let (input, ids) = rich_grouped_model();
        let grouped = layout_by_type(&input, false);
        assert_grouped_invariants(&input, &grouped, false);
        let flow = layout(&input);
        // Grouping must not re-rank: every card keeps its flow (dependency) rank.
        for card in &grouped.cards {
            assert_eq!(
                card.rank,
                rank_of(&flow, &card.id),
                "grouped rank of {} must be its global dependency rank",
                card.id
            );
        }
        // A concrete cross-lane same-rank pair: the two beta cards share a rank
        // in the beta lane, and alpha's target is strictly below both beta cards.
        assert_eq!(
            rank_of(&grouped, &ids["beta_mid"]),
            rank_of(&grouped, &ids["beta_side"])
        );
        let alpha_target = rect_of(&grouped, &ids["alpha_target"]);
        for beta_card in [&ids["beta_mid"], &ids["beta_side"]] {
            let rect = rect_of(&grouped, beta_card);
            assert!(
                rect.y + rect.h <= alpha_target.y + 0.01,
                "the higher-rank alpha target must be below the beta row: {:?} / {:?}",
                rect,
                alpha_target
            );
        }
        // Dependency direction still flows top-to-bottom in world y.
        assert!(rect_of(&grouped, &ids["alpha_src"]).y < rect_of(&grouped, &ids["beta_mid"]).y);
        assert!(rect_of(&grouped, &ids["beta_mid"]).y < alpha_target.y);
    }

    #[test]
    fn grouped_within_same_lane_and_rank_cards_follow_id_order() {
        // All rank 0, one lane: left-to-right order must be id order,
        // regardless of construction order.
        let first = id('a');
        let second = id('m');
        let third = id('z');
        let input = model(
            vec![
                typed_decision(&third, "same"),
                typed_decision(&first, "same"),
                typed_decision(&second, "same"),
            ],
            Vec::new(),
            Vec::new(),
        );
        let result = layout_by_type(&input, false);
        assert_grouped_invariants(&input, &result, false);
        assert_eq!(result.lanes.len(), 1);
        assert!(
            rect_of(&result, &first).x < rect_of(&result, &second).x
                && rect_of(&result, &second).x < rect_of(&result, &third).x,
            "same lane+rank cards must be laid out in id order: first {:?}, second {:?}, third {:?}",
            rect_of(&result, &first),
            rect_of(&result, &second),
            rect_of(&result, &third)
        );
    }

    #[test]
    fn grouped_lane_width_fits_the_widest_same_type_rank() {
        let source = id('z');
        let wide: Vec<String> = vec![id('a'), id('b'), id('c')];
        let mut nodes = vec![typed_decision(&source, "wide")];
        nodes.extend(wide.iter().map(|card_id| typed_decision(card_id, "wide")));
        nodes.push(typed_decision(&id('y'), "narrow"));
        let input = model(
            nodes,
            wide.iter().map(|card_id| edge(&source, card_id)).collect(),
            Vec::new(),
        );
        let result = layout_by_type(&input, false);
        assert_grouped_invariants(&input, &result, false);
        let lane = lane_of(&result, &source);
        assert_eq!(lane.kind_type.as_deref(), Some("wide"));
        let wide_span_right = wide
            .iter()
            .map(|card_id| {
                let r = rect_of(&result, card_id);
                r.x + r.w
            })
            .fold(f32::MIN, f32::max);
        let wide_span_left = wide
            .iter()
            .map(|card_id| rect_of(&result, card_id).x)
            .fold(f32::MAX, f32::min);
        assert!(
            wide_span_right - wide_span_left > rect_of(&result, &source).w,
            "fixture check: the three-card rank must be wider than the one-card rank"
        );
        assert!(
            lane.rect.w + 0.01 >= wide_span_right - wide_span_left,
            "lane {:?} width {} must fit the widest (three-card) rank span {}",
            lane.kind_type,
            lane.rect.w,
            wide_span_right - wide_span_left
        );
        assert!(
            lane.rect.x <= wide_span_left + 0.01
                && lane.rect.x + lane.rect.w + 0.01 >= wide_span_right,
            "lane rect {:?} must horizontally contain the widest rank row",
            lane.rect
        );
    }

    #[test]
    fn grouped_empty_model_and_untyped_only_models_have_no_phantom_lanes() {
        let empty_input = model(Vec::new(), Vec::new(), Vec::new());
        let empty_result = layout_by_type(&empty_input, false);
        assert!(empty_result.cards.is_empty());
        assert!(
            empty_result.lanes.is_empty(),
            "no cards means no lanes (not even an untyped one): {:#?}",
            empty_result.lanes
        );
        assert!(empty_result.edges.is_empty());
        assert!(
            empty_result.bounds.w > 0.0 && empty_result.bounds.h > 0.0,
            "empty bounds stay well-formed: {:?}",
            empty_result.bounds
        );
        assert_eq!(
            empty_result.zoom_to_fit.centre,
            empty_result.bounds.centre()
        );
        assert_grouped_invariants(&empty_input, &empty_result, false);

        let ghost_id = id('z');
        let blank = id('y');
        let input = model(
            vec![typed_decision(&blank, "  ")],
            vec![edge(&ghost_id, &blank)],
            vec![Ghost {
                id: ghost_id.clone(),
                short: ghost_id[..8].to_string(),
                pinned_by: vec![blank.clone()],
            }],
        );
        let result = layout_by_type(&input, false);
        assert_grouped_invariants(&input, &result, false);
        assert_eq!(
            result.lanes.len(),
            1,
            "only untyped cards means a single lane: {:#?}",
            result.lanes
        );
        assert_eq!(result.lanes[0].kind_type, None);
        assert_eq!(result.lanes[0].label, "untyped");
    }

    #[test]
    fn grouped_hidden_connectors_are_excluded_first_and_edges_condensed() {
        let a = id('z');
        let connector = id('y');
        let b = id('x');
        let mut stale_hop = edge(&connector, &b);
        stale_hop.stale = true;
        let input = model(
            vec![
                typed_decision(&a, "alpha"),
                typed_connector(&connector, "link", &[&b], &[&a]),
                typed_decision(&b, "beta"),
            ],
            vec![edge(&a, &connector), stale_hop],
            Vec::new(),
        );

        let shown = layout_by_type(&input, false);
        assert_grouped_invariants(&input, &shown, false);
        assert!(
            shown.cards.iter().any(|card| card.id == connector),
            "shown connectors get cards"
        );
        assert_eq!(
            lane_of(&shown, &connector).kind_type.as_deref(),
            Some("link"),
            "connectors group by their type too"
        );
        assert_eq!(shown.edges.len(), 2);

        let hidden = layout_by_type(&input, true);
        assert_grouped_invariants(&input, &hidden, true);
        assert!(
            hidden.cards.iter().all(|card| card.id != connector),
            "hidden connector must have no card: {:#?}",
            hidden.cards
        );
        assert!(
            hidden.lanes.iter().all(|lane| lane.kind_type.as_deref() != Some("link")),
            "a connector-only type must not leave an empty lane when connectors are hidden first: {:#?}",
            hidden.lanes
        );
        assert_eq!(
            hidden.edges.len(),
            1,
            "one condensed alpha->beta arrow: {:#?}",
            hidden.edges
        );
        let line = &hidden.edges[0];
        assert_eq!(
            (line.from.as_str(), line.to.as_str()),
            (a.as_str(), b.as_str())
        );
        assert!(
            line.flags.stale,
            "condensed flags must OR across hops: {line:?}"
        );
        assert!(
            !line.path.is_empty(),
            "condensed grouped edge still carries a full path: {line:?}"
        );
    }

    #[test]
    fn grouped_edge_paths_are_orthogonal_full_polylines_avoiding_every_card() {
        let (input, ids) = rich_grouped_model();
        let result = layout_by_type(&input, false);
        assert_grouped_invariants(&input, &result, false);
        assert!(!result.edges.is_empty());
        for line in &result.edges {
            assert!(
                line.path.len() >= 2,
                "path must include start and end: {line:?}"
            );
            assert_eq!(
                line.path.first().copied(),
                Some(line.start),
                "path starts at start: {line:?}"
            );
            assert_eq!(
                line.path.last().copied(),
                Some(line.end),
                "path ends at end: {line:?}"
            );
            for pair in line.path.windows(2) {
                assert!(
                    pair[0].0 == pair[1].0 || pair[0].1 == pair[1].1,
                    "every grouped segment must be axis-aligned: {:?} -> {:?} in {line:?}",
                    pair[0],
                    pair[1]
                );
            }
            for card in &result.cards {
                assert!(
                    !path_crosses_card(&line.path, &card.rect),
                    "edge {} -> {} must not cross unrelated card {} {:?}: {:?}",
                    line.from,
                    line.to,
                    card.id,
                    card.rect,
                    line.path
                );
            }
        }
        // The cross-type edge really travels between lanes (alpha lane -> beta lane).
        let cross = result
            .edges
            .iter()
            .find(|line| line.from == ids["alpha_src"] && line.to == ids["beta_mid"])
            .expect("cross-type edge");
        assert!(
            lane_of(&result, &cross.from).kind_type != lane_of(&result, &cross.to).kind_type,
            "fixture edge must cross lanes: {cross:?}"
        );
        assert!(!cross.back, "fixture cross-type edge is forward: {cross:?}");
    }

    #[test]
    fn grouped_long_forward_edges_route_around_intermediate_cards() {
        let a_src = id('z');
        let a_mid = id('y');
        let a_target = id('x');
        let b_mid = id('w');
        let b_target = id('v');
        let input = model(
            vec![
                typed_decision(&a_src, "alpha"),
                typed_decision(&a_mid, "alpha"),
                typed_decision(&a_target, "alpha"),
                typed_decision(&b_mid, "beta"),
                typed_decision(&b_target, "beta"),
            ],
            vec![
                edge(&a_src, &a_mid),
                edge(&a_mid, &a_target),
                edge(&a_src, &a_target), // long forward edge over the alpha intermediate card
                edge(&a_src, &b_mid),
                edge(&b_mid, &b_target),
                edge(&a_src, &b_target), // long forward edge over the beta intermediate card
            ],
            Vec::new(),
        );
        let result = layout_by_type(&input, false);
        assert_grouped_invariants(&input, &result, false);

        // Through the intermediate card's y-band the path must pass beside it
        // (in a gutter / side channel), never through its interior.
        let passes_beside_through_band = |line: &EdgeGeom, obstacle: &Rect| -> bool {
            line.path.windows(2).any(|pair| {
                let (p, q) = (pair[0], pair[1]);
                let band_overlap =
                    q.1.max(p.1).min(obstacle.y + obstacle.h) - p.1.min(q.1).max(obstacle.y);
                if band_overlap <= 0.01 {
                    return false;
                }
                if (p.0 - q.0).abs() <= 0.01 {
                    // Vertical segment crossing the band beside the card.
                    p.0 <= obstacle.x + 0.01 || p.0 >= obstacle.x + obstacle.w - 0.01
                } else {
                    // Horizontal segment at band height, disjoint from the card interior.
                    p.0.max(q.0) <= obstacle.x + 0.01
                        || p.0.min(q.0) >= obstacle.x + obstacle.w - 0.01
                }
            })
        };
        for (from, to, obstacle_id) in [(&a_src, &a_target, &a_mid), (&a_src, &b_target, &b_mid)] {
            let line = result
                .edges
                .iter()
                .find(|line| &line.from == from && &line.to == to)
                .unwrap_or_else(|| panic!("missing long edge {from} -> {to}"));
            assert!(!line.back, "long spanning edge must be forward: {line:?}");
            let obstacle = rect_of(&result, obstacle_id);
            assert!(
                !path_crosses_card(&line.path, &obstacle),
                "long edge {from} -> {to} must not route through intermediate card {} {:?}: {:?}",
                obstacle_id,
                obstacle,
                line.path
            );
            assert!(
                passes_beside_through_band(line, &obstacle),
                "long edge {from} -> {to} must pass beside intermediate card {} through its rank band: {:?}",
                obstacle_id, line.path
            );
            assert!(
                line.path.len() >= 3,
                "routing around a card needs intermediate vertices: {line:?}"
            );
        }
    }

    #[test]
    fn grouped_back_and_cycle_edges_loop_outside_lanes_without_crossing_cards() {
        // A three-lane cycle: no straight/downward channel exists for any hop.
        let a = id('z');
        let b = id('y');
        let c = id('x');
        let mut closing = edge(&c, &a);
        closing.cycle = true;
        let input = model(
            vec![
                typed_decision(&a, "alpha"),
                typed_decision(&b, "beta"),
                typed_decision(&c, "gamma"),
            ],
            vec![edge(&a, &b), edge(&b, &c), closing],
            Vec::new(),
        );
        let result = layout_by_type(&input, false);
        assert_grouped_invariants(&input, &result, false);
        assert_eq!(result.edges.len(), 3);
        for line in &result.edges {
            assert!(
                line.back,
                "cycle hop {} -> {} must be a back edge: {line:?}",
                line.from, line.to
            );
            assert!(
                line.path[1..line.path.len() - 1]
                    .iter()
                    .any(|point| result.lanes.iter().all(|lane| !point_in_rect(*point, &lane.rect))),
                "back edge {} -> {} must have an intermediate point outside every lane rect: {:?} lanes {:?}",
                line.from, line.to, line.path, result.lanes
            );
            for card in &result.cards {
                assert!(
                    !path_crosses_card(&line.path, &card.rect),
                    "back edge must not cross card {}: {line:?}",
                    card.id
                );
            }
        }

        // A cycle-flagged edge whose ranks do increase is still a back edge
        // and must still loop outside the lanes.
        let p = id('z');
        let q = id('y');
        let r = id('x');
        let mut flagged = edge(&p, &q);
        flagged.cycle = true;
        let chain = model(
            vec![
                typed_decision(&p, "alpha"),
                typed_decision(&q, "beta"),
                typed_decision(&r, "beta"),
            ],
            vec![flagged, edge(&q, &r)],
            Vec::new(),
        );
        let chained = layout_by_type(&chain, false);
        assert_grouped_invariants(&chain, &chained, false);
        let flagged_line = chained
            .edges
            .iter()
            .find(|line| line.from == p && line.to == q)
            .expect("cycle-flagged edge");
        assert!(
            flagged_line.back && flagged_line.flags.cycle,
            "cycle flag must force a back edge: {flagged_line:?}"
        );
        assert!(
            flagged_line.path[1..flagged_line.path.len() - 1]
                .iter()
                .any(|point| chained
                    .lanes
                    .iter()
                    .all(|lane| !point_in_rect(*point, &lane.rect))),
            "cycle-flagged edge must loop outside all lane rects: {:?}",
            flagged_line.path
        );
    }

    #[test]
    fn grouped_layout_is_deterministic_and_preserves_flow_ranks_sizes_and_edge_facts() {
        let (input, _ids) = rich_grouped_model();
        let first = layout_by_type(&input, false);
        let second = layout_by_type(&input, false);
        assert_eq!(
            first, second,
            "grouped layout must be byte-identical across runs"
        );

        let flow = layout(&input);
        let grouped_cards: BTreeMap<String, (usize, f32, f32)> = first
            .cards
            .iter()
            .map(|card| (card.id.clone(), (card.rank, card.rect.w, card.rect.h)))
            .collect();
        let flow_cards: BTreeMap<String, (usize, f32, f32)> = flow
            .cards
            .iter()
            .map(|card| (card.id.clone(), (card.rank, card.rect.w, card.rect.h)))
            .collect();
        assert_eq!(
            grouped_cards, flow_cards,
            "grouping must preserve flow ranks and card sizes"
        );

        // EdgeFlags has no Ord, so carry its fields explicitly in the set key.
        let edge_facts =
            |result: &Layout| -> BTreeSet<(String, String, bool, bool, bool, bool, bool)> {
                result
                    .edges
                    .iter()
                    .map(|line| {
                        (
                            line.from.clone(),
                            line.to.clone(),
                            line.back,
                            line.flags.stale,
                            line.flags.unpinned,
                            line.flags.dangling,
                            line.flags.cycle,
                        )
                    })
                    .collect()
            };
        assert_eq!(
            edge_facts(&first),
            edge_facts(&flow),
            "grouping must preserve edge pairs, back classification and flags for the same visible set"
        );
        assert!(first.edges.iter().all(|line| !line.path.is_empty()));
        assert!(flow.edges.iter().all(|line| line.path.is_empty()));

        // Hidden mode must likewise match the flow visible layout's facts.
        let (hidden_input, _) = rich_grouped_model();
        let grouped_hidden = layout_by_type(&hidden_input, true);
        let flow_hidden = layout_visible(&hidden_input, &BTreeMap::new(), true);
        assert_eq!(edge_facts(&grouped_hidden), edge_facts(&flow_hidden));
    }

    #[test]
    fn grouped_bounds_include_every_lane_and_header() {
        let (input, _ids) = rich_grouped_model();
        let result = layout_by_type(&input, false);
        let outer_x = result
            .lanes
            .iter()
            .map(|lane| lane.rect.x)
            .fold(f32::MAX, f32::min);
        let outer_right = result
            .lanes
            .iter()
            .map(|lane| lane.rect.x + lane.rect.w)
            .fold(f32::MIN, f32::max);
        let outer_y = result
            .lanes
            .iter()
            .map(|lane| lane.rect.y)
            .fold(f32::MAX, f32::min);
        let outer_bottom = result
            .lanes
            .iter()
            .map(|lane| lane.rect.y + lane.rect.h)
            .fold(f32::MIN, f32::max);
        assert!(
            result.bounds.x <= outer_x
                && result.bounds.y <= outer_y
                && result.bounds.x + result.bounds.w >= outer_right
                && result.bounds.y + result.bounds.h >= outer_bottom,
            "bounds {:?} must enclose all lane rects [{outer_x}, {outer_right}] x [{outer_y}, {outer_bottom}]: {:#?}",
            result.bounds, result.lanes
        );
        for lane in &result.lanes {
            assert!(
                contains_rect(&result.bounds, &lane.header),
                "bounds must include header {:?}",
                lane.header
            );
        }
        assert_eq!(result.zoom_to_fit.centre, result.bounds.centre());
    }

    // ---- Judge-added coverage (Stage A review): combinations the original
    // ---- fixtures did not exercise together. ----

    #[test]
    fn judge_grouped_variable_heights_multi_lane_ranks_long_and_back_edges() {
        // Rank 0: alpha decision, beta decision, ghost (untyped).
        // Rank 1: alpha connector (shorter), beta decision, gamma decision.
        // Rank 2: gamma decision, alpha decision. Plus a rank-skipping
        // alpha->gamma edge, a right-to-left-lane forward edge, and back
        // edges from the last rank to the first rank.
        let (a0, b0, ghost, a1, b1, g1, g2, a2) = (
            id('z'),
            id('y'),
            id('t'),
            id('x'),
            id('w'),
            id('v'),
            id('u'),
            id('s'),
        );
        // A separate two-node cycle component (its own fallback rank band), so
        // the back edges do not collapse the forward component's ranks.
        let (m, n) = (id('r'), id('q'));
        let mut closing = edge(&n, &m);
        closing.cycle = true;
        let input = model(
            vec![
                typed_decision(&a0, "alpha"),
                typed_decision(&b0, "beta"),
                typed_connector(&a1, "alpha", &[], &[]),
                typed_decision(&b1, "beta"),
                typed_decision(&g1, "gamma"),
                typed_decision(&g2, "gamma"),
                typed_decision(&a2, "alpha"),
                typed_decision(&m, "alpha"),
                typed_decision(&n, "beta"),
            ],
            vec![
                edge(&a0, &a1),
                edge(&a0, &b1),
                edge(&ghost, &g1),
                edge(&a0, &g2), // skips rank 1, crosses two lanes
                edge(&b1, &a2), // forward into a lane left of the source lane
                edge(&a1, &a2),
                edge(&g1, &g2),
                edge(&m, &n),
                closing, // cycle component hop, cycle-flagged
            ],
            vec![Ghost {
                id: ghost.clone(),
                short: ghost[..8].to_string(),
                pinned_by: vec![a0.clone()],
            }],
        );
        let result = layout_by_type(&input, false);
        assert_grouped_invariants(&input, &result, false);
        // Same-rank alignment across lanes despite different card heights:
        // the shorter alpha connector shares its band with taller decisions.
        let conn = rect_of(&result, &a1);
        let dec = rect_of(&result, &b1);
        assert!(
            conn.h < dec.h,
            "fixture check: connector is shorter than a decision"
        );
        let overlap_top = conn.y.max(dec.y);
        let overlap_bottom = (conn.y + conn.h).min(dec.y + dec.h);
        assert!(
            overlap_top < overlap_bottom,
            "rank-1 cards in different lanes must share the aligned band: {conn:?} / {dec:?}"
        );
        // Both cycle-component edges are back edges looping outside every
        // lane, and bounds cover their out-of-lane channel points.
        for (from, to) in [(&m, &n), (&n, &m)] {
            let line = result
                .edges
                .iter()
                .find(|l| &l.from == from && &l.to == to)
                .expect("back edge present");
            assert!(line.back, "cycle-component edge must be back: {line:?}");
            for card in &result.cards {
                assert!(
                    !path_crosses_card(&line.path, &card.rect),
                    "back edge {line:?} must not cross card {}",
                    card.id
                );
            }
            for point in &line.path {
                assert!(
                    point.0 <= result.bounds.x + result.bounds.w
                        && point.1 <= result.bounds.y + result.bounds.h,
                    "bounds must fit back-edge channel point {point:?}: {:?}",
                    result.bounds
                );
            }
        }
        // Long skip edge is forward, orthogonal and card-free (helper-checked),
        // and the right-to-left forward edge is not misclassified as back.
        let skip = result
            .edges
            .iter()
            .find(|l| l.from == a0 && l.to == g2)
            .expect("skip edge");
        assert!(!skip.back, "rank-skipping edge must be forward: {skip:?}");
        let rtl = result
            .edges
            .iter()
            .find(|l| l.from == b1 && l.to == a2)
            .expect("right-to-left edge");
        assert!(
            !rtl.back,
            "forward edge into a leftward lane must stay forward: {rtl:?}"
        );
    }

    #[test]
    fn judge_grouped_pure_cycle_and_self_loop_stay_outside_lanes() {
        let (a, b, c) = (id('z'), id('y'), id('x'));
        let mut closing = edge(&c, &a);
        closing.cycle = true;
        let input = model(
            vec![
                typed_decision(&a, "alpha"),
                typed_decision(&b, "beta"),
                typed_decision(&c, "gamma"),
            ],
            vec![edge(&a, &b), edge(&b, &c), closing, edge(&a, &a)],
            Vec::new(),
        );
        let result = layout_by_type(&input, false);
        assert_grouped_invariants(&input, &result, false);
        assert_eq!(
            result.edges.len(),
            4,
            "cycle hops plus the self-loop: {:#?}",
            result.edges
        );
        assert!(
            result.edges.iter().all(|l| l.back),
            "every pure-cycle/self-loop edge must be back: {:#?}",
            result.edges
        );
        // Single-rank fallback: all cards share one aligned band.
        assert_eq!(rank_of(&result, &a), rank_of(&result, &b));
        assert_eq!(rank_of(&result, &b), rank_of(&result, &c));
    }

    #[test]
    fn judge_grouped_single_type_back_edge_routes_right_of_the_only_lane() {
        let (a, b, c) = (id('z'), id('y'), id('x'));
        let mut closing = edge(&c, &a);
        closing.cycle = true;
        let input = model(
            vec![
                typed_decision(&a, "only"),
                typed_decision(&b, "only"),
                typed_decision(&c, "only"),
            ],
            vec![edge(&a, &b), edge(&b, &c), closing],
            Vec::new(),
        );
        let result = layout_by_type(&input, false);
        assert_grouped_invariants(&input, &result, false);
        assert_eq!(result.lanes.len(), 1);
        let line = result
            .edges
            .iter()
            .find(|l| l.from == c && l.to == a)
            .expect("closing edge");
        assert!(line.back, "closing edge must be back: {line:?}");
        let lane_right = result.lanes[0].rect.x + result.lanes[0].rect.w;
        assert!(
            line.path[1..line.path.len() - 1]
                .iter()
                .any(|p| p.0 > lane_right),
            "single-lane back edge must channel right of the lane: {:?} lane right {lane_right}",
            line.path
        );
        assert!(
            result.bounds.x + result.bounds.w > lane_right,
            "bounds must extend to the back channel: {:?}",
            result.bounds
        );
    }

    #[test]
    fn judge_grouped_hidden_connectors_reflow_without_phantom_lanes() {
        // Two connector-only types in a chain; hiding must remove both lanes
        // and compact the remaining alpha/beta columns (no gaps left behind
        // beyond the normal gutter, checked via lane adjacency in helpers).
        let (a, link_a, link_b, b, c) = (id('z'), id('y'), id('x'), id('w'), id('v'));
        let input = model(
            vec![
                typed_decision(&a, "alpha"),
                typed_connector(&link_a, "link-a", &[], &[]),
                typed_connector(&link_b, "link-b", &[], &[]),
                typed_decision(&b, "beta"),
                typed_decision(&c, "beta"),
            ],
            vec![
                edge(&a, &link_a),
                edge(&link_a, &link_b),
                edge(&link_b, &b),
                edge(&link_b, &c),
            ],
            Vec::new(),
        );
        let shown = layout_by_type(&input, false);
        assert_grouped_invariants(&input, &shown, false);
        let shown_keys: Vec<Option<String>> =
            shown.lanes.iter().map(|l| l.kind_type.clone()).collect();
        assert_eq!(
            shown_keys,
            vec![
                Some("alpha".into()),
                Some("beta".into()),
                Some("link-a".into()),
                Some("link-b".into())
            ]
        );
        let hidden = layout_by_type(&input, true);
        assert_grouped_invariants(&input, &hidden, true);
        let hidden_keys: Vec<Option<String>> =
            hidden.lanes.iter().map(|l| l.kind_type.clone()).collect();
        assert_eq!(
            hidden_keys,
            vec![Some("alpha".into()), Some("beta".into())],
            "hidden connector types must leave no lane: {:#?}",
            hidden.lanes
        );
        // Condensed edges match the flow hidden layout's endpoints.
        let flow_hidden = layout_visible(&input, &BTreeMap::new(), true);
        let mut grouped_pairs: Vec<(String, String)> = hidden
            .edges
            .iter()
            .map(|l| (l.from.clone(), l.to.clone()))
            .collect();
        let mut flow_pairs: Vec<(String, String)> = flow_hidden
            .edges
            .iter()
            .map(|l| (l.from.clone(), l.to.clone()))
            .collect();
        grouped_pairs.sort();
        flow_pairs.sort();
        assert_eq!(grouped_pairs, flow_pairs);
        assert!(hidden.edges.iter().all(|l| !l.path.is_empty()));
    }

    // ---------------------------------------------------------------------------------
    // Fit contract: every layout mode exposes only the graph centre, with no fixed
    // zoom floor or ceiling anywhere in the layout/viewport contract.

    #[test]
    fn every_layout_mode_exposes_a_centre_only_zoom_to_fit() {
        let source = include_str!("layout.rs");
        let production = source
            .split("\n#[cfg(test)]\nmod tests {")
            .next()
            .expect("layout production source");
        for forbidden in [
            "const MIN_ZOOM",
            "const MAX_ZOOM",
            "pub min_zoom",
            "pub max_zoom",
            "min_zoom:",
            "max_zoom:",
        ] {
            assert!(
                !production.contains(forbidden),
                "the layout contract must not keep a fixed zoom limit {forbidden:?}"
            );
        }

        let (input, _ids) = rich_grouped_model();
        for (name, result) in [
            ("flow", layout(&input)),
            ("lanes", layout_by_type(&input, false)),
            ("lanes hidden", layout_by_type(&input, true)),
            ("clusters", layout_by_type_clusters(&input, false)),
            ("clusters hidden", layout_by_type_clusters(&input, true)),
        ] {
            let ZoomToFit { centre, .. } = result.zoom_to_fit;
            assert_eq!(centre, result.bounds.centre(), "{name} fit centre");
        }
    }

    // ---------------------------------------------------------------------------------
    // Clustered grouped layout. The projection itself is the contract under test; the
    // source pin below keeps the entry point in place while the behavioural helpers
    // encode the full geometric contract for the implementation step.
    // RED note: these tests call `layout_by_type_clusters`, which the plan adds. Until
    // that production entry point exists the test target intentionally does not compile;
    // the rest of the suite is red independently (see the named failures in the report).

    #[test]
    fn layout_by_type_clusters_is_a_public_projection_reusing_the_grouped_inputs() {
        let source = include_str!("layout.rs");
        let production = source
            .split("\n#[cfg(test)]\nmod tests {")
            .next()
            .expect("layout production source");
        let at = production
            .find("pub fn layout_by_type_clusters(")
            .unwrap_or_else(|| panic!("layout must expose `pub fn layout_by_type_clusters(model, hide)`: {production:?}"));
        let open = at
            + production[at..]
                .find('{')
                .expect("layout_by_type_clusters body");
        let mut depth = 0usize;
        let mut end = production.len();
        for (offset, ch) in production[open..].char_indices() {
            match ch {
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        end = open + offset + 1;
                        break;
                    }
                }
                _ => {}
            }
        }
        let body = &production[at..end];
        for needle in ["kind_type", "rank", "Lane", "EdgeGeom"] {
            assert!(
                body.contains(needle),
                "layout_by_type_clusters must build on the grouped inputs and carry {needle:?}: {body:?}"
            );
        }
    }

    fn cluster_many_type_model() -> (Model, BTreeMap<&'static str, String>) {
        let ids: BTreeMap<&'static str, String> = BTreeMap::from([
            ("a1", id('z')),
            ("a2", id('y')),
            ("b1", id('x')),
            ("b2", id('w')),
            ("c1", id('v')),
            ("c2", id('u')),
            ("d1", id('t')),
            ("e1", id('s')),
            ("f1", id('r')),
            ("ghost", id('q')),
            ("untyped", id('p')),
            ("blank", id('o')),
            ("link", id('n')),
        ]);
        let ghost_id = ids["ghost"].clone();
        let input = model(
            vec![
                typed_decision(&ids["a1"], "alpha"),
                typed_decision(&ids["a2"], "alpha"),
                typed_decision(&ids["b1"], "beta"),
                typed_connector(&ids["b2"], "beta", &[&ids["a1"]], &[&ids["c1"]]),
                typed_decision(&ids["c1"], "gamma"),
                typed_decision(&ids["c2"], "gamma"),
                typed_decision(&ids["d1"], "delta"),
                typed_decision(&ids["e1"], "epsilon"),
                typed_decision(&ids["f1"], "zeta"),
                typed_decision(&ids["untyped"], ""),
                typed_decision(&ids["blank"], "   "),
                typed_connector(&ids["link"], "link-type", &[], &[]),
            ],
            vec![
                edge(&ghost_id, &ids["a1"]),
                edge(&ids["a1"], &ids["a2"]),
                edge(&ids["a2"], &ids["b1"]),
                edge(&ids["b1"], &ids["b2"]),
                edge(&ids["b2"], &ids["c1"]),
                edge(&ids["c1"], &ids["c2"]),
                edge(&ids["c2"], &ids["d1"]),
                edge(&ids["d1"], &ids["e1"]),
                edge(&ids["e1"], &ids["f1"]),
                edge(&ids["a1"], &ids["f1"]),
                edge(&ids["f1"], &ids["untyped"]),
                edge(&ids["untyped"], &ids["blank"]),
            ],
            vec![Ghost {
                id: ghost_id.clone(),
                short: ghost_id[..8].to_string(),
                pinned_by: vec![ids["a1"].clone()],
            }],
        );
        (input, ids)
    }

    fn cluster_cycle_model() -> Model {
        let (a, b, c) = (id('z'), id('y'), id('x'));
        let mut closing = edge(&c, &a);
        closing.cycle = true;
        model(
            vec![
                typed_decision(&a, "alpha"),
                typed_decision(&b, "beta"),
                typed_decision(&c, "gamma"),
            ],
            vec![edge(&a, &b), edge(&b, &c), closing, edge(&b, &b)],
            Vec::new(),
        )
    }

    fn close_point(actual: (f32, f32), expected: (f32, f32), what: &str) {
        assert!(
            (actual.0 - expected.0).abs() <= 0.01 && (actual.1 - expected.1).abs() <= 0.01,
            "{what}: expected {expected:?}, got {actual:?}"
        );
    }

    fn distinct_positions(values: impl Iterator<Item = f32>) -> usize {
        let mut seen: Vec<f32> = Vec::new();
        for value in values {
            if !seen.iter().any(|other| (other - value).abs() <= 0.01) {
                seen.push(value);
            }
        }
        seen.len()
    }

    /// Every invariant the clustered projection promises: identical grouping keys and
    /// membership to the lane projection, compact disjoint cluster boxes tiled in a
    /// deterministic 2D grid with reserved headers, row-packed members by rank then id,
    /// no card overlap, flow ranks/sizes/edge facts preserved, orthogonal full edge
    /// polylines that never cross a card, back edges looping outside every cluster, and
    /// bounds/zoom accounting.
    fn assert_clustered_invariants(input: &Model, result: &Layout, hide: bool) {
        let mut expected_cards: BTreeSet<String> = input
            .nodes
            .iter()
            .filter(|(_, node)| !hide || node.kind != deccy::record::Kind::Connector)
            .map(|(card_id, _)| card_id.clone())
            .collect();
        expected_cards.extend(input.ghosts.keys().cloned());
        let actual_cards: BTreeSet<String> =
            result.cards.iter().map(|card| card.id.clone()).collect();
        assert_eq!(
            actual_cards, expected_cards,
            "clustered cards must be exactly the visible nodes plus ghosts: {:#?}",
            result.cards
        );
        assert_eq!(
            result.cards.len(),
            expected_cards.len(),
            "every visible node/ghost gets exactly one card"
        );

        // Same grouping keys, labels and membership as the lane projection.
        let lanes = layout_by_type(input, hide);
        let lane_keys: Vec<Option<String>> = lanes
            .lanes
            .iter()
            .map(|lane| lane.kind_type.clone())
            .collect();
        let cluster_keys: Vec<Option<String>> = result
            .lanes
            .iter()
            .map(|lane| lane.kind_type.clone())
            .collect();
        assert_eq!(
            cluster_keys, lane_keys,
            "clusters must use the same keys in the same order as lanes"
        );
        for (cluster, lane) in result.lanes.iter().zip(lanes.lanes.iter()) {
            let cluster_members: BTreeSet<String> = cluster.members.iter().cloned().collect();
            let lane_members: BTreeSet<String> = lane.members.iter().cloned().collect();
            assert_eq!(
                cluster_members, lane_members,
                "cluster membership must match lane membership for {:?}",
                cluster.kind_type
            );
            assert_eq!(
                cluster_members.len(),
                cluster.members.len(),
                "a cluster must not repeat members: {cluster:?}"
            );
            assert_eq!(
                cluster.label, lane.label,
                "cluster labels must match lane labels"
            );
            assert!(
                !cluster.members.is_empty(),
                "a cluster must not be empty: {cluster:?}"
            );
        }

        // Compact boxes: header reserved at the top, every member wholly below it inside.
        for cluster in &result.lanes {
            assert!(
                contains_rect(&cluster.rect, &cluster.header),
                "header must sit inside its cluster: {cluster:?}"
            );
            assert!(
                cluster.header.y >= cluster.rect.y - 0.01,
                "header inside top: {cluster:?}"
            );
            assert!(
                cluster.header.bottom() <= cluster.rect.bottom() + 0.01,
                "header inside bottom: {cluster:?}"
            );
            for member in &cluster.members {
                let card = rect_of(result, member);
                assert!(
                    contains_rect(&cluster.rect, &card),
                    "card {member} {card:?} must sit wholly inside cluster {:?}",
                    cluster.rect
                );
                assert!(
                    card.y >= cluster.header.bottom() - 0.01,
                    "card {member} must sit below the cluster header: {card:?} vs {:?}",
                    cluster.header
                );
            }
        }

        // Cluster boxes are disjoint with gaps, and no two cards overlap.
        for (index, left) in result.lanes.iter().enumerate() {
            for right in result.lanes.iter().skip(index + 1) {
                assert!(
                    !overlaps(&left.rect, &right.rect),
                    "cluster boxes must be disjoint: {:?} vs {:?}",
                    left.rect,
                    right.rect
                );
            }
        }
        for (index, left) in result.cards.iter().enumerate() {
            for right in result.cards.iter().skip(index + 1) {
                assert!(
                    !overlaps(&left.rect, &right.rect),
                    "cards must not overlap: {} {:?} vs {} {:?}",
                    left.id,
                    left.rect,
                    right.id,
                    right.rect
                );
            }
        }

        // Deterministic balanced 2D tiling, row-major in lane-key order.
        let mut previous: Option<Rect> = None;
        for cluster in &result.lanes {
            if let Some(previous) = previous {
                if (cluster.rect.y - previous.y).abs() <= 0.01 {
                    assert!(
                        cluster.rect.x > previous.x + 0.01,
                        "clusters in one row must advance left-to-right in key order: {previous:?} then {:?}", cluster.rect
                    );
                } else {
                    assert!(
                        cluster.rect.y > previous.y + 0.01,
                        "grid rows must advance downward in key order: {previous:?} then {:?}",
                        cluster.rect
                    );
                }
            }
            previous = Some(cluster.rect);
        }
        if result.lanes.len() >= 4 {
            let columns = distinct_positions(result.lanes.iter().map(|lane| lane.rect.x));
            let rows = distinct_positions(result.lanes.iter().map(|lane| lane.rect.y));
            assert!(
                columns >= 2,
                "a grid of {} clusters must be genuinely 2D (columns), not one column",
                result.lanes.len()
            );
            assert!(
                rows >= 2,
                "a grid of {} clusters must be genuinely 2D (rows), not one row",
                result.lanes.len()
            );
            let expected = (result.lanes.len() as f32).sqrt().ceil() as usize;
            assert!(
                columns <= expected + 1 && rows <= expected + 1,
                "the grid should stay roughly square: n={} expected~{expected} columns={columns} rows={rows}",
                result.lanes.len()
            );
        }

        // Members are packed in rows by ascending global rank; within a row, id order
        // goes left-to-right and cards share the row's top.
        for cluster in &result.lanes {
            let mut by_rank: BTreeMap<usize, Vec<String>> = BTreeMap::new();
            for member in &cluster.members {
                by_rank
                    .entry(rank_of(result, member))
                    .or_default()
                    .push(member.clone());
            }
            let mut previous_bottom: Option<f32> = None;
            for (rank, row) in &by_rank {
                let rects: Vec<Rect> = row.iter().map(|member| rect_of(result, member)).collect();
                for rect in &rects {
                    if let Some(bottom) = previous_bottom {
                        assert!(
                            rect.y >= bottom - 0.01,
                            "rank {rank} row must sit below the previous row: {rect:?} vs {bottom}"
                        );
                    }
                }
                let mut sorted_ids = row.clone();
                sorted_ids.sort();
                let mut by_x = row.clone();
                by_x.sort_by(|left, right| {
                    rect_of(result, left).x.total_cmp(&rect_of(result, right).x)
                });
                assert_eq!(
                    by_x, sorted_ids,
                    "within one cluster row, id order must go left-to-right: rank {rank} {row:?}"
                );
                for pair in rects.windows(2) {
                    assert!(
                        pair[0].right() <= pair[1].x + 0.01,
                        "row cards must not overlap: {:?} vs {:?}",
                        pair[0],
                        pair[1]
                    );
                    assert!(
                        (pair[0].y - pair[1].y).abs() <= 0.01,
                        "one rank row must share a top: {:?} vs {:?}",
                        pair[0],
                        pair[1]
                    );
                }
                previous_bottom = Some(
                    rects
                        .iter()
                        .map(|rect| rect.bottom())
                        .fold(f32::MIN, f32::max),
                );
            }
        }

        // Flow ranks, sizes and ghost flags are preserved.
        let flow = layout_visible(input, &BTreeMap::new(), hide);
        for card in &result.cards {
            let flow_card = flow
                .cards
                .iter()
                .find(|candidate| candidate.id == card.id)
                .unwrap_or_else(|| panic!("no flow card for {}", card.id));
            assert_eq!(
                card.rank, flow_card.rank,
                "clustered rank must equal the flow rank for {}",
                card.id
            );
            assert_eq!(
                (card.rect.w, card.rect.h),
                (flow_card.rect.w, flow_card.rect.h),
                "clustered size must equal the flow size for {}",
                card.id
            );
            assert_eq!(card.ghost, flow_card.ghost, "ghost flag for {}", card.id);
        }

        // Full orthogonal edge paths from source bottom-centre to target top-centre.
        for line in &result.edges {
            let from = rect_of(result, &line.from);
            let to = rect_of(result, &line.to);
            assert!(
                line.path.len() >= 2,
                "path must include start and end: {line:?}"
            );
            close_point(
                line.path[0],
                (from.x + from.w * 0.5, from.bottom()),
                "path starts at source bottom-centre",
            );
            close_point(
                *line.path.last().expect("path end"),
                (to.x + to.w * 0.5, to.y),
                "path ends at target top-centre",
            );
            close_point(line.start, line.path[0], "start field matches path");
            close_point(
                line.end,
                *line.path.last().expect("path end"),
                "end field matches path",
            );
            for pair in line.path.windows(2) {
                assert!(
                    pair[0].0 == pair[1].0 || pair[0].1 == pair[1].1,
                    "every clustered segment must be axis-aligned: {:?} -> {:?} in {line:?}",
                    pair[0],
                    pair[1]
                );
            }
            for card in &result.cards {
                assert!(
                    !path_crosses_card(&line.path, &card.rect),
                    "edge {} -> {} must not cross card {} {:?}: {:?}",
                    line.from,
                    line.to,
                    card.id,
                    card.rect,
                    line.path
                );
            }
            let from_rank = rank_of(result, &line.from);
            let to_rank = rank_of(result, &line.to);
            if !line.back {
                assert!(from_rank < to_rank, "forward edge {} -> {} must go from lower to higher rank: {from_rank} -> {to_rank}", line.from, line.to);
            } else {
                assert!(
                    line.path.iter().any(|point| result
                        .lanes
                        .iter()
                        .all(|lane| !point_in_rect(*point, &lane.rect))),
                    "back/cycle edge {} -> {} must loop outside every cluster: {:?}",
                    line.from,
                    line.to,
                    line.path
                );
            }
        }
        // EdgeFlags has no Ord, so carry its fields explicitly in the set key. `back` is
        // layout-dependent (a cluster packing may route a rank-increasing edge sideways),
        // so only the flags themselves are required to match the flow projection.
        let edge_facts = |layout: &Layout| -> BTreeSet<(String, String, bool, bool, bool, bool)> {
            layout
                .edges
                .iter()
                .map(|line| {
                    (
                        line.from.clone(),
                        line.to.clone(),
                        line.flags.stale,
                        line.flags.unpinned,
                        line.flags.dangling,
                        line.flags.cycle,
                    )
                })
                .collect()
        };
        assert_eq!(
            edge_facts(result),
            edge_facts(&flow),
            "clusters must preserve edge pairs and flags"
        );

        // Bounds enclose cards, cluster rects/headers and edge paths, plus the margin.
        let mut min_x = f32::MAX;
        let mut min_y = f32::MAX;
        let mut max_x = f32::MIN;
        let mut max_y = f32::MIN;
        let mut include = |x: f32, y: f32| {
            min_x = min_x.min(x);
            min_y = min_y.min(y);
            max_x = max_x.max(x);
            max_y = max_y.max(y);
        };
        for card in &result.cards {
            include(card.rect.x, card.rect.y);
            include(card.rect.right(), card.rect.bottom());
        }
        for lane in &result.lanes {
            include(lane.rect.x, lane.rect.y);
            include(lane.rect.right(), lane.rect.bottom());
            include(lane.header.x, lane.header.y);
            include(lane.header.right(), lane.header.bottom());
        }
        for line in &result.edges {
            for point in &line.path {
                include(point.0, point.1);
            }
        }
        assert!(
            result.bounds.x <= min_x - MARGIN + 0.01,
            "bounds must keep the left margin: {:?} vs min_x {min_x}",
            result.bounds
        );
        assert!(
            result.bounds.y <= min_y - MARGIN + 0.01,
            "bounds must keep the top margin: {:?} vs min_y {min_y}",
            result.bounds
        );
        assert!(
            result.bounds.right() >= max_x + MARGIN - 0.01,
            "bounds must keep the right margin: {:?} vs max_x {max_x}",
            result.bounds
        );
        assert!(
            result.bounds.bottom() >= max_y + MARGIN - 0.01,
            "bounds must keep the bottom margin: {:?} vs max_y {max_y}",
            result.bounds
        );
        assert_eq!(
            result.zoom_to_fit.centre,
            result.bounds.centre(),
            "zoom centre must equal bounds centre"
        );
    }

    #[test]
    fn clustered_layout_tiles_compact_type_clusters_in_a_two_dimensional_grid() {
        let (input, _ids) = cluster_many_type_model();
        let result = layout_by_type_clusters(&input, false);
        assert_clustered_invariants(&input, &result, false);
        assert_eq!(
            result.lanes.len(),
            8,
            "alpha, beta, gamma, delta, epsilon, zeta, link-type + untyped: {:#?}",
            result.lanes
        );
        let tallest = result
            .lanes
            .iter()
            .map(|lane| lane.rect.h)
            .fold(0.0_f32, f32::max);
        assert!(
            tallest < result.bounds.h,
            "clusters must be compact bounded boxes, not full-height lanes: {tallest} vs bounds {}",
            result.bounds.h
        );
        assert_eq!(
            result,
            layout_by_type_clusters(&input, false),
            "clustered layout must be deterministic"
        );
    }

    #[test]
    fn clustered_hidden_connectors_reflow_with_the_same_membership_as_lanes() {
        let (input, _ids) = cluster_many_type_model();
        let shown = layout_by_type_clusters(&input, true);
        assert_clustered_invariants(&input, &shown, true);
        let lanes = layout_by_type(&input, true);
        let cluster_keys: Vec<Option<String>> = shown
            .lanes
            .iter()
            .map(|lane| lane.kind_type.clone())
            .collect();
        let lane_keys: Vec<Option<String>> = lanes
            .lanes
            .iter()
            .map(|lane| lane.kind_type.clone())
            .collect();
        assert_eq!(
            cluster_keys, lane_keys,
            "hidden connector types must reflow exactly like lanes"
        );
        assert!(
            !shown
                .lanes
                .iter()
                .any(|lane| lane.kind_type.as_deref() == Some("link-type")),
            "a hidden connector-only type must leave no phantom cluster: {:#?}",
            shown.lanes
        );
    }

    #[test]
    fn clustered_back_cycle_and_self_loops_route_outside_the_clusters() {
        let input = cluster_cycle_model();
        let result = layout_by_type_clusters(&input, false);
        assert_clustered_invariants(&input, &result, false);
        assert!(
            result.edges.iter().any(|line| line.flags.cycle),
            "fixture must keep a cycle edge: {:#?}",
            result.edges
        );
        let self_loop = result
            .edges
            .iter()
            .find(|line| line.from == line.to)
            .expect("self-loop edge");
        assert!(
            self_loop.back,
            "a self-loop must be classified back: {self_loop:?}"
        );
        assert!(
            self_loop.path.iter().any(|point| result
                .lanes
                .iter()
                .all(|lane| !point_in_rect(*point, &lane.rect))),
            "the self-loop must channel outside every cluster: {:?}",
            self_loop.path
        );
    }

    #[test]
    fn clustered_empty_model_has_no_cards_edges_or_clusters() {
        let input = model(vec![], vec![], vec![]);
        let result = layout_by_type_clusters(&input, false);
        assert!(
            result.cards.is_empty(),
            "empty model has no cards: {:#?}",
            result.cards
        );
        assert!(
            result.edges.is_empty(),
            "empty model has no edges: {:#?}",
            result.edges
        );
        assert!(
            result.lanes.is_empty(),
            "empty model has no clusters: {:#?}",
            result.lanes
        );
        assert_eq!(result.zoom_to_fit.centre, result.bounds.centre());
    }

    // ---- filter_layout: visibility projection of a fixed arrangement ----

    fn filter_fixture() -> Layout {
        let card = |id: &str, x: f32, y: f32, w: f32, h: f32, rank: usize, ghost: bool| Card {
            id: id.to_string(),
            rect: Rect { x, y, w, h },
            rank,
            ghost,
        };
        let geom = |from: &str, to: &str| EdgeGeom {
            from: from.to_string(),
            to: to.to_string(),
            start: (0., 0.),
            c1: (1., 1.),
            c2: (2., 2.),
            end: (3., 3.),
            path: vec![(0., 0.), (3., 3.)],
            back: false,
            flags: EdgeFlags::default(),
        };
        Layout {
            cards: vec![
                card("a", 0., 0., 216., 64., 0, false),
                card("b", 300., 0., 216., 64., 1, false),
                card("c", 600., 200., 160., 40., 2, true),
            ],
            edges: vec![geom("a", "b"), geom("b", "c"), geom("a", "c")],
            bounds: Rect {
                x: -1000.,
                y: -1000.,
                w: 4000.,
                h: 4000.,
            },
            zoom_to_fit: ZoomToFit {
                centre: (1000., 1000.),
            },
            condensed: false,
            lanes: vec![
                Lane {
                    kind_type: Some("alpha".to_string()),
                    label: "alpha".to_string(),
                    rect: Rect {
                        x: -20.,
                        y: -10.,
                        w: 560.,
                        h: 400.,
                    },
                    header: Rect {
                        x: -12.,
                        y: 2.,
                        w: 544.,
                        h: 28.,
                    },
                    members: vec!["a".to_string(), "b".to_string()],
                },
                Lane {
                    kind_type: Some("gamma".to_string()),
                    label: "gamma".to_string(),
                    rect: Rect {
                        x: 580.,
                        y: 180.,
                        w: 200.,
                        h: 100.,
                    },
                    header: Rect {
                        x: 588.,
                        y: 192.,
                        w: 184.,
                        h: 28.,
                    },
                    members: vec!["c".to_string()],
                },
            ],
        }
    }

    #[test]
    fn filter_layout_preserves_visible_geometry_and_drops_empty_lanes_and_dangling_edges() {
        let full = filter_fixture();
        let visible: BTreeSet<String> = ["a".to_string(), "c".to_string()].into_iter().collect();
        let filtered = filter_layout(&full, &visible);
        // Visible cards keep their exact rect/rank/ghost; hidden ones vanish.
        let expected_cards: Vec<Card> = full
            .cards
            .iter()
            .filter(|card| visible.contains(&card.id))
            .cloned()
            .collect();
        assert_eq!(filtered.cards, expected_cards);
        // Only edges with both endpoints visible survive, geometry untouched.
        assert_eq!(filtered.edges.len(), 1);
        assert_eq!(filtered.edges[0], full.edges[2]);
        // Non-empty lane keeps rect/header/label with members filtered;
        // the lane whose only member is hidden in this projection drops.
        // (gamma's member c is visible, so it stays; alpha gates on b.)
        assert_eq!(filtered.lanes.len(), 2);
        assert_eq!(filtered.lanes[0].rect, full.lanes[0].rect);
        assert_eq!(filtered.lanes[0].header, full.lanes[0].header);
        assert_eq!(filtered.lanes[0].label, full.lanes[0].label);
        assert_eq!(filtered.lanes[0].members, vec!["a".to_string()]);
        assert_eq!(filtered.lanes[1].members, vec!["c".to_string()]);
        // Bounds/zoom refit the visible cards only, not the full arrangement.
        assert_eq!(filtered.bounds, bounds_of(&filtered.cards));
        assert_eq!(filtered.bounds.x, -MARGIN);
        assert_eq!(filtered.bounds.y, -MARGIN);
        assert_eq!(filtered.zoom_to_fit.centre, filtered.bounds.centre());
        assert_ne!(filtered.zoom_to_fit.centre, full.zoom_to_fit.centre);
    }

    #[test]
    fn filter_layout_drops_a_lane_left_empty_by_the_filter() {
        let full = filter_fixture();
        let visible: BTreeSet<String> = ["a".to_string()].into_iter().collect();
        let filtered = filter_layout(&full, &visible);
        assert_eq!(filtered.cards.len(), 1);
        assert!(
            filtered.edges.is_empty(),
            "no edge has both endpoints visible: {:#?}",
            filtered.edges
        );
        assert_eq!(
            filtered.lanes.len(),
            1,
            "gamma lane must drop when c is hidden: {:#?}",
            filtered.lanes
        );
        assert_eq!(filtered.lanes[0].kind_type.as_deref(), Some("alpha"));
        assert_eq!(filtered.lanes[0].rect, full.lanes[0].rect);
    }

    #[test]
    fn filter_layout_with_nothing_visible_is_the_empty_layout() {
        let full = filter_fixture();
        let filtered = filter_layout(&full, &BTreeSet::new());
        assert!(
            filtered.cards.is_empty() && filtered.edges.is_empty() && filtered.lanes.is_empty()
        );
        assert_eq!(
            filtered.bounds,
            Rect {
                x: 0.,
                y: 0.,
                w: 1.,
                h: 1.
            }
        );
        assert_eq!(filtered.zoom_to_fit.centre, (0.5, 0.5));
    }
}
