//! Contracts for the pure `Model → world geometry` projection.
//!
//! No gpui types live here. `layout()` returns world coordinates; the pane applies
//! `screen = world * zoom + pan`. The tests below are the gate.

use std::collections::{BTreeMap, BTreeSet};

use crate::model::Model;

const DECISION_W: f32 = 216.;
const DECISION_H: f32 = 64.;
const CONNECTOR_W: f32 = 176.;
const CONNECTOR_H: f32 = 48.;
const GHOST_W: f32 = 160.;
const GHOST_H: f32 = 40.;
const LAYER_DX: f32 = 110.;
const ROW_DY: f32 = 28.;
const MARGIN: f32 = 60.;
const BACK_BASE: f32 = 80.;
const BACK_STEP: f32 = 16.;
const BACK_THRESHOLD: f32 = 24.;
const MIN_ZOOM: f32 = 0.35;
const MAX_ZOOM: f32 = 2.5;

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
        self.x < other.right() && other.x < self.right() && self.y < other.bottom() && other.y < self.bottom()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Card {
    pub id: String,
    pub rect: Rect,
    pub rank: usize,
    pub ghost: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct EdgeGeom {
    pub from: String,
    pub to: String,
    pub start: (f32, f32),
    pub c1: (f32, f32),
    pub c2: (f32, f32),
    pub end: (f32, f32),
    /// A back edge (target not to the right of its source, or a cycle) loops visibly.
    pub back: bool,
}

/// Pure data for the pane's `f` key: the centre of the graph bounds and the zoom clamp.
/// The pane computes `zoom = (pane.w / bounds.w).min(pane.h / bounds.h).clamp(min_zoom, max_zoom)`
/// and pans so `centre` lands in the pane's centre.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ZoomToFit {
    pub centre: (f32, f32),
    pub min_zoom: f32,
    pub max_zoom: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Layout {
    pub cards: Vec<Card>,
    pub edges: Vec<EdgeGeom>,
    pub bounds: Rect,
    pub zoom_to_fit: ZoomToFit,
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
    keyed.sort_by(|left, right| left.0.total_cmp(&right.0).then_with(|| left.1.cmp(&right.1)));
    layers.insert(
        rank,
        keyed.into_iter().map(|(_, id)| id).collect(),
    );
}

fn route_edges(
    model: &Model,
    rects: &BTreeMap<String, Rect>,
    ranks: &BTreeMap<String, usize>,
) -> Vec<EdgeGeom> {
    let mut sibling: BTreeMap<(usize, usize), usize> = BTreeMap::new();
    let mut edges = Vec::new();
    for edge in &model.edges {
        let (Some(from), Some(to)) = (rects.get(&edge.from), rects.get(&edge.to)) else {
            continue;
        };
        let start = (from.right(), from.y + from.h * 0.5);
        let end = (to.x, to.y + to.h * 0.5);
        let from_rank = ranks[&edge.from];
        let to_rank = ranks[&edge.to];
        let back = edge.cycle || to_rank <= from_rank || to.x < from.right() + BACK_THRESHOLD;
        let index = sibling.entry((from_rank, to_rank)).or_default();
        let k = *index;
        *index += 1;
        let middle = (start.0 + end.0) * 0.5;
        let mut c1 = (middle, start.1);
        let mut c2 = (middle, end.1);
        if back {
            let sign = if end.1 >= start.1 { 1. } else { -1. };
            let offset = sign * (BACK_BASE + BACK_STEP * k as f32);
            c1.1 += offset;
            c2.1 += offset;
        }
        edges.push(EdgeGeom {
            from: edge.from.clone(),
            to: edge.to.clone(),
            start,
            c1,
            c2,
            end,
            back,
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
        let min_x = cards.iter().map(|card| card.rect.x).fold(f32::MAX, f32::min);
        let min_y = cards.iter().map(|card| card.rect.y).fold(f32::MAX, f32::min);
        let max_x = cards.iter().map(|card| card.rect.right()).fold(f32::MIN, f32::max);
        let max_y = cards.iter().map(|card| card.rect.bottom()).fold(f32::MIN, f32::max);
        Rect {
            x: min_x - MARGIN,
            y: min_y - MARGIN,
            w: max_x - min_x + 2. * MARGIN,
            h: max_y - min_y + 2. * MARGIN,
        }
    }
}

pub fn layout(model: &Model) -> Layout {
    let mut ids: BTreeSet<String> = model.nodes.keys().cloned().collect();
    ids.extend(model.ghosts.keys().cloned());

    let mut predecessors: BTreeMap<String, BTreeSet<String>> =
        ids.iter().map(|id| (id.clone(), BTreeSet::new())).collect();
    let mut successors: BTreeMap<String, BTreeSet<String>> =
        ids.iter().map(|id| (id.clone(), BTreeSet::new())).collect();
    let mut pairs: Vec<(String, String)> = Vec::new();
    for edge in &model.edges {
        if edge.from == edge.to || !ids.contains(&edge.from) || !ids.contains(&edge.to) {
            continue;
        }
        pairs.push((edge.from.clone(), edge.to.clone()));
        successors
            .get_mut(&edge.from)
            .expect("edge source was initialised")
            .insert(edge.to.clone());
        predecessors
            .get_mut(&edge.to)
            .expect("edge target was initialised")
            .insert(edge.from.clone());
    }
    let ranks = rank(&ids, &pairs, &predecessors, &successors);

    let mut layers: BTreeMap<usize, Vec<String>> = BTreeMap::new();
    for id in &ids {
        layers
            .entry(ranks[id])
            .or_default()
            .push(id.clone());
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

    fn layer_height(model: &Model, layer: &[String]) -> f32 {
        let mut height = 0.;
        for (index, id) in layer.iter().enumerate() {
            if index > 0 {
                height += ROW_DY;
            }
            height += card_size(model, id).1;
        }
        height
    }
    let tallest = layers
        .values()
        .map(|layer| layer_height(model, layer))
        .fold(0.0_f32, f32::max);
    let mut cards = Vec::new();
    let mut rects: BTreeMap<String, Rect> = BTreeMap::new();
    let mut layer_x = MARGIN;
    for (rank, layer) in &layers {
        let width = layer
            .iter()
            .map(|id| card_size(model, id).0)
            .fold(0.0_f32, f32::max);
        let top = MARGIN + (tallest - layer_height(model, layer)) * 0.5;
        let mut y = top;
        for id in layer {
            let (w, h) = card_size(model, id);
            let rect = Rect {
                x: layer_x + (width - w) * 0.5,
                y,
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
            y += h + ROW_DY;
        }
        layer_x += width + LAYER_DX;
    }

    let edges = route_edges(model, &rects, &ranks);
    let bounds = bounds_of(&cards);
    let (cx, cy) = bounds.centre();
    Layout {
        cards,
        edges,
        bounds,
        zoom_to_fit: ZoomToFit {
            centre: (cx, cy),
            min_zoom: MIN_ZOOM,
            max_zoom: MAX_ZOOM,
        },
    }
}

/// Automatic layout with per-card world-centre overrides. Unknown ids are ignored; an empty
/// map returns the automatic layout unchanged.
pub fn layout_with(model: &Model, positions: &BTreeMap<String, (f32, f32)>) -> Layout {
    let mut result = layout(model);
    if positions.is_empty() {
        return result;
    }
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
    result.edges = route_edges(model, &rects, &ranks);
    result.bounds = bounds_of(&result.cards);
    result.zoom_to_fit.centre = result.bounds.centre();
    result
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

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
            nodes: nodes.into_iter().map(|node| (node.id.clone(), node)).collect(),
            order: Vec::new(),
            edges,
            ghosts: ghosts.into_iter().map(|ghost| (ghost.id.clone(), ghost)).collect(),
            findings: Vec::new(),
            counts: Counts::default(),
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
            result.edges.iter().any(|line| line.from == a && line.to == x),
            "missing edge {a} -> {x}: {:#?}",
            result.edges
        );
        assert!(
            result.edges.iter().any(|line| line.from == x && line.to == b),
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
        assert_eq!(result.cards.len(), 5, "every node needs exactly one card: {:#?}", result.cards);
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
            let mut ys: Vec<(String, f32)> = cards.iter().map(|card| (card.id.clone(), card.rect.y)).collect();
            ys.sort_by(|left, right| left.0.cmp(&right.0));
            for pair in ys.windows(2) {
                assert!(
                    pair[0].1 != pair[1].1,
                    "layer {rank} gives {} and {} the same y",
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
            vec![connector_card(&x, &[&y], &[]), connector_card(&y, &[&x], &[]), decision_card(&z)],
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
        assert_eq!(result.edges.len(), 2, "both cycle edges should be drawn: {:#?}", result.edges);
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
            vec![edge(&a, &connector), edge(&b, &connector), edge(&ghost_id, &connector)],
            vec![ghost],
        );

        let result = layout(&input);
        assert_eq!(result.cards.len(), 4, "three nodes plus a ghost: {:#?}", result.cards);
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
            result.cards.iter().any(|card| card.ghost && card.id == ghost_id),
            "the ghost needs its own card: {:#?}",
            result.cards
        );
    }

    #[test]
    fn edge_endpoints_touch_cards_and_forward_control_points_advance() {
        let a = id('z');
        let connector = id('y');
        let b = id('x');
        let input = model(
            vec![decision_card(&a), connector_card(&connector, &[&a], &[]), decision_card(&b)],
            vec![edge(&a, &connector), edge(&connector, &b)],
            Vec::new(),
        );

        let result = layout(&input);
        assert_eq!(result.edges.len(), 2, "edges: {:#?}", result.edges);
        for line in &result.edges {
            let from = rect_of(&result, &line.from);
            let to = rect_of(&result, &line.to);
            assert!(
                (line.start.0 - right(&from)).abs() <= 2.0
                    && line.start.1 >= from.y - 2.0
                    && line.start.1 <= bottom(&from) + 2.0,
                "start {:?} is not on the right edge of {:?}",
                line.start,
                from
            );
            assert!(
                (line.end.0 - to.x).abs() <= 2.0
                    && line.end.1 >= to.y - 2.0
                    && line.end.1 <= bottom(&to) + 2.0,
                "end {:?} is not on the left edge of {:?}",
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
                    line.c1.0 > line.start.0,
                    "forward edge {} -> {} has c1.x <= start.x: {:?}",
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
            vec![decision_card(&a), decision_card(&b), connector_card(&connector, &[&a, &b], &[])],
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
        assert_eq!(first, second, "layout must be deterministic: {first:#?} / {second:#?}");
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
        nodes.push(connector_card(&connector, &[], &sources.iter().map(String::as_str).collect::<Vec<_>>()));
        let input = model(nodes, sources.iter().map(|source| edge(source, &connector)).collect(), Vec::new());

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
                (line.end.0 - target.x).abs() <= 2.0,
                "fan-in edge from {} misses the connector: {:?}",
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
        assert_eq!(snapshot(&first), snapshot(&layout(&input)), "wide fan-in must be deterministic");
    }

    #[test]
    fn two_layer_cycle_loops_visibly_without_overlap_and_is_deterministic() {
        let x = id('z');
        let y = id('y');
        let input = model(
            vec![connector_card(&x, &[&y], &[]), connector_card(&y, &[&x], &[])],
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
                (line.c1.1 - line.start.1).abs() >= BACK_BASE,
                "back edge needs a visible vertical offset: {line:?}"
            );
            offsets.push(line.c1.1.to_bits());
        }
        offsets.sort();
        assert_ne!(offsets[0], offsets[1], "sibling back edges need distinct offsets");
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
        assert_eq!(snapshot(&first), snapshot(&layout(&input)), "cycle layout must be deterministic");
    }

    #[test]
    fn layout_with_places_cards_at_given_world_centres() {
        let a = id('z');
        let connector = id('y');
        let b = id('x');
        let input = model(
            vec![decision_card(&a), connector_card(&connector, &[&a], &[]), decision_card(&b)],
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
            vec![decision_card(&a), connector_card(&connector, &[&a], &[]), decision_card(&b)],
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
            (rect.x, rect.y + rect.h * 0.5),
            "incoming edge must land on the moved card's left edge: {incoming:?} / {rect:?}"
        );
        assert_eq!(
            outgoing.start,
            (rect.right(), rect.y + rect.h * 0.5),
            "outgoing edge must leave the moved card's right edge: {outgoing:?} / {rect:?}"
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
}
