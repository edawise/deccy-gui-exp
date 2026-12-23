//! Adversarial Stage 1A tests (pure/state performance).
//!
//! These tests encode the Stage 1A acceptance requirements without prescribing
//! a particular implementation: layout/length/read-time bounds and observable
//! correctness of the existing public APIs.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use crate::history::{ChangeKind, ChangeLayer, EdgeKey, RevisionId};
use crate::history_view::{HistoryListing, HistoryRow, HistoryView};
use crate::layout;
use crate::model::{Badness, Counts, End, Ghost, Model, PinRow, VisEdge, VisNode};

// ---------------------------------------------------------------------------
// Model builders
// ---------------------------------------------------------------------------

fn decision_card(id: &str, kind_type: &str) -> VisNode {
    VisNode {
        id: id.to_string(),
        short: id.chars().take(8).collect(),
        kind: deccy::record::Kind::Decision,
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

fn connector_card(id: &str, kind_type: &str, head: &[&str], tail: &[&str]) -> VisNode {
    let pin = |target: &str| PinRow {
        target: target.to_string(),
        at: "0".repeat(64),
        stale: None,
        unpinned: false,
        dangling: false,
    };
    VisNode {
        id: id.to_string(),
        short: id.chars().take(8).collect(),
        kind: deccy::record::Kind::Connector,
        kind_type: kind_type.to_string(),
        title: format!("Connector {id}"),
        digest: "0".repeat(64),
        rationale: None,
        claims: Vec::new(),
        head: head.iter().map(|target| pin(target)).collect(),
        tail: tail.iter().map(|target| pin(target)).collect(),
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

fn stale_edge(from: &str, to: &str) -> VisEdge {
    VisEdge {
        stale: true,
        ..edge(from, to)
    }
}

fn cycle_edge(from: &str, to: &str) -> VisEdge {
    VisEdge {
        cycle: true,
        ..edge(from, to)
    }
}

fn model(nodes: Vec<VisNode>, edges: Vec<VisEdge>) -> Model {
    let order: Vec<String> = nodes.iter().map(|node| node.id.clone()).collect();
    Model {
        root: std::path::PathBuf::from("/unused"),
        vcs: deccy::vcs::Backend::None,
        nodes: nodes
            .into_iter()
            .map(|node| (node.id.clone(), node))
            .collect(),
        order,
        edges,
        ghosts: BTreeMap::new(),
        findings: Vec::new(),
        counts: Counts::default(),
        conflicts: crate::conflicts::ConflictState::NoVcs,
    }
}

/// A starting decision, a `root` connector, `diamonds` layers of two
/// fully-connected connectors each, and an ending decision. With connector
/// chains crawled forward/backward without memoization this produces 2^diamonds
/// paths per edge.
fn diamond_chain_model(diamonds: usize) -> (Model, String, String) {
    let start = "decision-start".to_string();
    let end = "decision-end".to_string();
    let root = "connector-root".to_string();

    let mut nodes = vec![
        decision_card(&start, "core"),
        decision_card(&end, "core"),
        connector_card(&root, "check", &[], &[]),
    ];
    let mut edges = vec![edge(&start, &root)];

    let mut previous = vec![root];
    for layer in 0..diamonds {
        let a = format!("connector-a-{layer:02}");
        let b = format!("connector-b-{layer:02}");
        nodes.push(connector_card(&a, "check", &[], &[]));
        nodes.push(connector_card(&b, "check", &[], &[]));
        for parent in &previous {
            edges.push(edge(parent, &a));
            edges.push(edge(parent, &b));
        }
        previous = vec![a, b];
    }
    for parent in &previous {
        edges.push(edge(parent, &end));
    }

    (model(nodes, edges), start, end)
}

fn assert_visible_edge_invariants(layout: &layout::Layout, start: &str, end: &str) {
    let card_ids: BTreeSet<String> = layout.cards.iter().map(|card| card.id.clone()).collect();
    let mut seen_pairs = BTreeSet::new();
    for edge in &layout.edges {
        assert!(
            card_ids.contains(&edge.from),
            "edge source {} is not a visible card (cards: {card_ids:?})",
            edge.from
        );
        assert!(
            card_ids.contains(&edge.to),
            "edge target {} is not a visible card (cards: {card_ids:?})",
            edge.to
        );
        assert_ne!(edge.from, edge.to, "condensed layout produced a self edge");
        assert!(
            seen_pairs.insert((edge.from.clone(), edge.to.clone())),
            "duplicate condensed edge {} -> {}",
            edge.from,
            edge.to
        );
    }
    assert!(
        seen_pairs.contains(&(start.to_string(), end.to_string())),
        "condensed chain dropped the start -> end edge: {seen_pairs:?}"
    );
}

// ---------------------------------------------------------------------------
// 2. Condensed connector plans: correctness + no exponential blow-up
// ---------------------------------------------------------------------------

#[test]
fn condensed_small_diamond_chain_keeps_the_condensed_edge_and_flags() {
    // Two parallel connector routes from `start` to `end`, one stale; both must
    // collapse into one visible decision-to-decision edge that ORs the flags.
    let start = "decision-start".to_string();
    let end = "decision-end".to_string();
    let c1 = "connector-one".to_string();
    let c2 = "connector-two".to_string();
    let input = model(
        vec![
            decision_card(&start, "core"),
            decision_card(&end, "core"),
            connector_card(&c1, "check", &[], &[]),
            connector_card(&c2, "check", &[], &[]),
        ],
        vec![
            edge(&start, &c1),
            stale_edge(&start, &c2),
            edge(&c1, &end),
            edge(&c2, &end),
        ],
    );

    let result = layout::layout_visible(&input, &BTreeMap::new(), true);
    let card_ids: BTreeSet<String> = result.cards.iter().map(|card| card.id.clone()).collect();
    assert_eq!(
        card_ids,
        BTreeSet::from([start.clone(), end.clone()]),
        "only the decision endpoints should be visible with hide_connectors"
    );
    assert_eq!(
        result.edges.len(),
        1,
        "parallel connector paths must condense to one edge"
    );
    let only = &result.edges[0];
    assert_eq!(only.from, start);
    assert_eq!(only.to, end);
    assert!(
        only.flags.stale,
        "flags along the condensed path must be ORed"
    );
    assert_visible_edge_invariants(&result, &start, &end);
}

#[test]
fn condensed_plans_chain_of_diamonds_completes_quickly() {
    let (input, start, end) = diamond_chain_model(18);

    let (tx, rx) = mpsc::channel();
    let started = Instant::now();
    thread::spawn(move || {
        let result = layout::layout_visible(&input, &BTreeMap::new(), true);
        let _ = tx.send(result);
    });
    match rx.recv_timeout(Duration::from_secs(2)) {
        Ok(result) => {
            assert!(
                started.elapsed() < Duration::from_secs(2),
                "condensed diamond layout took {:?}",
                started.elapsed()
            );
            let card_ids: BTreeSet<String> =
                result.cards.iter().map(|card| card.id.clone()).collect();
            assert_eq!(card_ids, BTreeSet::from([start.clone(), end.clone()]));
            assert_eq!(result.edges.len(), 1, "expected one condensed start -> end edge");
            assert_visible_edge_invariants(&result, &start, &end);
        }
        Err(error) => panic!(
            "condensed_plans/layout_visible did not finish within 2s for an 18-diamond connector chain ({error:?})"
        ),
    }
}

// ---------------------------------------------------------------------------
// 3. Cluster layout stays fast as N grows
// ---------------------------------------------------------------------------

fn clustered_model(node_count: usize, type_count: usize, edges_per_node: usize) -> Model {
    let types = ["storage", "model", "schema", "architecture", "framework"];
    let ids: Vec<String> = (0..node_count)
        .map(|index| format!("decision-{index:04}"))
        .collect();
    let nodes: Vec<VisNode> = ids
        .iter()
        .enumerate()
        .map(|(index, id)| decision_card(id, types[index % type_count.min(types.len())]))
        .collect();

    let mut edges = Vec::new();
    for index in 0..node_count {
        // Mix short and long forward edges so routing spans the whole grid.
        for step in [1usize, 7, 13, 23].into_iter().take(edges_per_node.max(1)) {
            let target = index + step;
            if target < node_count {
                edges.push(edge(&ids[index], &ids[target]));
            }
        }
    }
    model(nodes, edges)
}

fn dense_cluster_model(node_count: usize, type_count: usize, ghost_count: usize) -> Model {
    let types = ["storage", "model", "schema", "architecture", "framework"];
    let ids: Vec<String> = (0..node_count)
        .map(|index| format!("decision-{index:04}"))
        .collect();
    let nodes: Vec<VisNode> = ids
        .iter()
        .enumerate()
        .map(|(index, id)| {
            let kind_type = types[index % type_count.min(types.len())];
            let hash = (index as u64)
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            let mixed = (hash >> 33) % 2 == 0;
            if mixed {
                connector_card(id, kind_type, &[], &[])
            } else {
                decision_card(id, kind_type)
            }
        })
        .collect();
    let mut edges = Vec::new();
    for from in 0..node_count {
        for to in (from + 1)..node_count {
            edges.push(cycle_edge(&ids[from], &ids[to]));
            edges.push(cycle_edge(&ids[to], &ids[from]));
        }
    }
    let mut built = model(nodes, edges);
    for index in 0..ghost_count {
        let id = format!("ghost-{index:04}");
        built.ghosts.insert(
            id.clone(),
            Ghost {
                short: id.chars().take(8).collect(),
                pinned_by: vec!["decision-0000".to_string()],
                id,
            },
        );
    }
    built
}

#[test]
fn cluster_layout_seventy_nodes_completes_within_three_seconds() {
    let input = dense_cluster_model(70, 5, 16);
    let expected_ids: BTreeSet<String> = input
        .nodes
        .keys()
        .chain(input.ghosts.keys())
        .cloned()
        .collect();
    let expected_edges: BTreeSet<(String, String)> = input
        .edges
        .iter()
        .map(|edge| (edge.from.clone(), edge.to.clone()))
        .collect();

    let (tx, rx) = mpsc::channel();
    let started = Instant::now();
    thread::spawn(move || {
        let result = layout::layout_by_type_clusters(&input, false);
        let _ = tx.send(result);
    });
    match rx.recv_timeout(Duration::from_secs(3)) {
        Ok(result) => {
            assert!(
                started.elapsed() < Duration::from_secs(3),
                "cluster layout took {:?}",
                started.elapsed()
            );
            let actual_ids: BTreeSet<String> =
                result.cards.iter().map(|card| card.id.clone()).collect();
            assert_eq!(
                actual_ids, expected_ids,
                "cluster layout must keep every card"
            );
            assert_eq!(
                result.cards.len(),
                expected_ids.len(),
                "cluster layout must not duplicate cards"
            );
            let actual_edges: BTreeSet<(String, String)> = result
                .edges
                .iter()
                .map(|edge| (edge.from.clone(), edge.to.clone()))
                .collect();
            assert_eq!(
                actual_edges, expected_edges,
                "cluster layout must keep every edge once"
            );
            for edge in &result.edges {
                assert!(
                    edge.path.len() >= 2,
                    "cluster edge {} -> {} has no routed path",
                    edge.from,
                    edge.to
                );
            }
            let bounds = result.bounds;
            assert!(
                bounds.w.is_finite()
                    && bounds.h.is_finite()
                    && bounds.x.is_finite()
                    && bounds.y.is_finite()
                    && bounds.w > 0.0
                    && bounds.h > 0.0,
                "layout bounds must be finite and positive: {bounds:?}"
            );
            for card in &result.cards {
                assert!(
                    card.rect.x >= bounds.x
                        && card.rect.y >= bounds.y
                        && card.rect.x + card.rect.w <= bounds.x + bounds.w + 0.01
                        && card.rect.y + card.rect.h <= bounds.y + bounds.h + 0.01,
                    "card {} lies outside bounds: card {:?} bounds {bounds:?}",
                    card.id,
                    card.rect
                );
            }
        }
        Err(error) => panic!(
            "layout_by_type_clusters did not finish within 3s for 70 nodes + 16 ghosts ({error:?})"
        ),
    }
}

// ---------------------------------------------------------------------------
// 4. 300-node grouped/large layout performance sanity (guard once green)
// ---------------------------------------------------------------------------

#[test]
fn large_three_hundred_node_layouts_stay_bounded() {
    let input = clustered_model(300, 5, 2);
    let visible: BTreeSet<String> = input.nodes.keys().cloned().collect();
    let expected_ids = visible.clone();

    let (tx, rx) = mpsc::channel();
    let started = Instant::now();
    thread::spawn(move || {
        let flow = layout::layout_visible(&input, &BTreeMap::new(), false);
        let grouped = layout::layout_by_type_with_visible(&input, false, &visible);
        let _ = tx.send((flow, grouped));
    });
    match rx.recv_timeout(Duration::from_secs(8)) {
        Ok((flow, grouped)) => {
            let elapsed = started.elapsed();
            assert!(
                elapsed < Duration::from_secs(8),
                "300-node flow + grouped layouts took {elapsed:?}"
            );
            for (label, result) in [("flow", &flow), ("grouped", &grouped)] {
                let actual: BTreeSet<String> =
                    result.cards.iter().map(|card| card.id.clone()).collect();
                assert_eq!(actual, expected_ids, "{label} layout must keep every card");
                assert_eq!(
                    result.cards.len(),
                    expected_ids.len(),
                    "{label} layout must not duplicate cards"
                );
                assert!(
                    result.bounds.w.is_finite()
                        && result.bounds.h.is_finite()
                        && result.bounds.w > 0.0
                        && result.bounds.h > 0.0,
                    "{label} layout bounds must be finite: {:?}",
                    result.bounds
                );
            }
        }
        Err(error) => {
            panic!("300-node flow + grouped layouts did not finish within 8s ({error:?})")
        }
    }
}

// ---------------------------------------------------------------------------
// 5. History derived-state recomputation
// ---------------------------------------------------------------------------

fn history_fixture(branch_count: usize, chain_len: usize, nodes_per_layer: usize) -> HistoryView {
    let branch_names: Vec<String> = (0..branch_count)
        .map(|index| {
            if index == 0 {
                "main".to_string()
            } else {
                format!("branch-{index:02}")
            }
        })
        .collect();

    let mut rows = Vec::new();
    let root = "root0000".to_string();
    rows.push(HistoryRow::new(&root, &[], "main", "root"));

    // Every branch gets its own linear chain of `chain_len` revisions from root.
    for (branch_index, branch) in branch_names.iter().enumerate() {
        let mut parent = root.clone();
        for step in 0..chain_len {
            let revision = format!("b{branch_index}rev{step:04}");
            rows.push(HistoryRow::new(
                &revision,
                &[parent.as_str()],
                branch,
                &format!("{branch} change {step}"),
            ));
            parent = revision;
        }
    }
    // Newest first.
    rows.reverse();

    let mut view = HistoryView::new();
    view.set_listing(HistoryListing::Ready(rows));

    let mut layers = Vec::new();
    for (branch_index, _branch) in branch_names.iter().enumerate() {
        let mut parent = root.clone();
        for step in 0..chain_len {
            let revision = format!("b{branch_index}rev{step:04}");
            let edge = EdgeKey::new(RevisionId::commit(&parent), RevisionId::commit(&revision));
            let mut layer = ChangeLayer::new(edge, RevisionId::commit(&revision));
            for node_offset in 0..nodes_per_layer {
                let node = format!("node-{node_offset:03}");
                let digest = format!("{branch_index}-{step}-{node_offset}");
                layer.record(
                    &node,
                    ChangeKind::Changed,
                    &digest,
                    &format!("src/{node}.rs"),
                );
            }
            layers.push(layer);
            parent = revision;
        }
    }

    // Select every branch and anchor each one at root so contributed_state walks
    // all of each branch's layers.
    for (branch_index, branch) in branch_names.iter().enumerate() {
        let head = format!("b{branch_index}rev{:04}", chain_len - 1);
        assert!(view.select_branch(branch, &head));
        assert!(view.focus_revision(branch, &head));
        assert!(view.set_anchor(branch, RevisionId::commit(&root)));
    }
    assert!(view.set_primary("main"));

    let dag = view.dag();
    let request = view
        .request_for_range(&dag)
        .expect("range request for uncached primary range");
    for layer in layers {
        let status = view.apply_answer(request, layer);
        assert_ne!(
            status,
            crate::history::CacheStatus::Stale,
            "setup answers must be accepted by the cache"
        );
    }

    view
}

#[test]
fn history_derived_reads_do_not_recompute_layers_on_every_call() {
    const BRANCHES: usize = 6;
    const CHAIN_LEN: usize = 30;
    let view = history_fixture(BRANCHES, CHAIN_LEN, 80);
    let dag = view.dag();
    let sample_node = "node-000";

    // Correctness baseline: the composed state/marks actually contain the cached
    // layers' data, so an implementation cannot "speed up" by returning empties.
    let state = view.contributed_state(&dag);
    assert_eq!(
        state.len(),
        80,
        "contributed state should hold all 80 nodes"
    );
    assert!(state.contains(sample_node));
    let marks = view.range_marks(&dag);
    assert_eq!(
        marks.len(),
        80,
        "range marks should cover every recorded node"
    );
    let paths = view.range_paths(&dag);
    assert_eq!(
        paths.len(),
        80,
        "range paths should cover every recorded node"
    );
    let stack = view
        .stack_info(&dag, sample_node)
        .expect("sample node stack");
    assert!(
        stack.count > 1,
        "sample node should have multiple distinct versions across the range"
    );
    assert!(!view.breadcrumb(&dag).is_empty());

    const ITERATIONS: usize = 200;
    let started = Instant::now();
    let mut checksum: usize = 0;
    for _ in 0..ITERATIONS {
        let state = view.contributed_state(&dag);
        checksum = checksum.wrapping_add(state.len());
        checksum = checksum.wrapping_add(state.summary().versions);
        checksum = checksum.wrapping_add(view.range_state(&dag).len());
        checksum = checksum.wrapping_add(view.range_marks(&dag).len());
        checksum = checksum.wrapping_add(view.range_paths(&dag).len());
        checksum = checksum.wrapping_add(
            view.stack_info(&dag, sample_node)
                .map_or(0, |info| info.count),
        );
        checksum = checksum.wrapping_add(view.breadcrumb(&dag).len());
        checksum = checksum.wrapping_add(view.lens_marks(&dag).len());
        checksum = checksum.wrapping_add(view.branches().len());
        checksum = checksum.wrapping_add(view.filtered_branches().len());
        checksum = checksum.wrapping_add(view.range_progress(&dag).total);
        checksum = checksum.wrapping_add(match view.range_coverage(&dag) {
            crate::history_view::RangeCoverage::Final => 1,
            crate::history_view::RangeCoverage::Provisional => 2,
        });
        checksum = std::hint::black_box(checksum);
    }
    let elapsed = started.elapsed();
    eprintln!(
        "STAGE1A history derived reads: {ITERATIONS} iterations over {} cached layers took {:?} (checksum {checksum})",
        BRANCHES * CHAIN_LEN,
        elapsed
    );
    assert!(
        elapsed < Duration::from_millis(1500),
        "{ITERATIONS} iterations of history derived reads took {elapsed:?} (threshold 1.5s); repeated reads must reuse composed state instead of re-applying every layer"
    );
}
