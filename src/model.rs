//! Contracts for the view-facing projection of one `deccy` graph.
//!
//! This module deliberately contains no UI types: `Model::load` reads a store once and joins
//! every `Graph` report into the rows, edges, findings and counts the view renders. The tests
//! below are the gate for step 2.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::fmt;
use std::path::{Path, PathBuf};

/// Everything the view needs after one read of a store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Model {
    pub root: PathBuf,
    pub vcs: deccy::vcs::Backend,
    pub nodes: BTreeMap<String, VisNode>,
    /// Left-rail order: kind (decisions first), then id.
    pub order: Vec<String>,
    pub edges: Vec<VisEdge>,
    /// Dangling pin targets, keyed by the id nobody owns.
    pub ghosts: BTreeMap<String, Ghost>,
    pub findings: Vec<Finding>,
    pub counts: Counts,
    pub conflicts: crate::conflicts::ConflictState,
}

/// One loaded node, with its pins and the indices of its findings pre-joined.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VisNode {
    pub id: String,
    /// Shortest-unique prefix from `deccy::ids::abbreviate`.
    pub short: String,
    pub kind: deccy::record::Kind,
    pub kind_type: String,
    pub title: String,
    pub digest: String,
    /// The rationale pointer, not the prose bytes.
    pub rationale: Option<String>,
    pub claims: Vec<ClaimRow>,
    pub head: Vec<PinRow>,
    pub tail: Vec<PinRow>,
    pub bad: Badness,
    /// Indices into `Model::findings`; every index must be in range.
    pub findings: Vec<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaimRow {
    pub path: String,
    pub at: String,
    /// Recorded digest plus the digest the file has now, when they differ.
    pub drift: Option<String>,
    /// Reason the claimed file could not be read, when it is missing.
    pub missing: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PinRow {
    pub target: String,
    pub at: String,
    /// `(expected, actual)`: both 64-hex digests, only when the pin is stale.
    pub stale: Option<(String, String)>,
    pub unpinned: bool,
    pub dangling: bool,
}

/// One edge per `(from → to)` pair: a tail pin runs `pin target → connector`, a head pin
/// runs `connector → pin target`. Ends are merged when they draw the same pair.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VisEdge {
    pub from: String,
    pub to: String,
    pub ends: Vec<End>,
    pub stale: bool,
    pub unpinned: bool,
    pub cycle: bool,
    pub dangling: bool,
}

/// Which sort of pin contributed to an edge: `Head` goes `connector → pin target`,
/// `Tail` goes `pin target → connector`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum End {
    Head,
    Tail,
}

/// A pinned id with no node file of its own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ghost {
    pub id: String,
    pub short: String,
    /// Connectors that pin this id.
    pub pinned_by: Vec<String>,
}

/// Counts and flags that drive a card's badge and ring colour.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Badness {
    pub stale: usize,
    pub unpinned: usize,
    pub dangling: usize,
    pub drift: usize,
    pub missing_claim: usize,
    pub missing_rationale: bool,
    pub orphan: bool,
    pub no_rationale: bool,
    pub in_cycle: bool,
    pub broken: bool,
}

/// Mirrors the count lines of `deccy status` exactly, including its key spellings.
///
/// `no_rationale` here is the status key `no-rationale`; `missing_claims` and
/// `missing_rationales` are the status keys `missing-claims` and `missing-rationales`.
/// `conflicted` is always present here and is zero when status omits the key, so a store with
/// conflicts still has the same count for every other key.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Counts {
    pub nodes: usize,
    pub decisions: usize,
    pub connectors: usize,
    pub stale: usize,
    pub drift: usize,
    pub collisions: usize,
    pub orphans: usize,
    pub no_rationale: usize,
    pub missing_claims: usize,
    pub missing_rationales: usize,
    pub unpinned: usize,
    pub dangling: usize,
    pub cycles: usize,
    pub broken: usize,
    pub conflicted: usize,
}

/// A problem is something `deccy validate` would report; a work item is a `status` category
/// only (stale, drift, orphan, no-rationale).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Problem,
    WorkItem,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    pub code: String,
    /// Pre-rendered from `Graph`'s own `line()` / `render()` / `message()`.
    pub line: String,
    pub level: Level,
    pub node: Option<String>,
}

/// Only a `Graph::load` refusal can stop a reload; it is carried verbatim.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoadError {
    Refusal(deccy::refusal::Refusal),
}

impl fmt::Display for LoadError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LoadError::Refusal(refusal) => write!(formatter, "{refusal}"),
        }
    }
}

/// `(connector, end, pin target)` — the key every end-specific report shares.
type PinKey = (String, String, String);

type EdgeKey = (String, String); // (from, to): tail (pin target, connector), head (connector, pin target); also (id, path)

fn pin_row(
    connector: &str,
    end: &str,
    pin: &deccy::record::Pin,
    stale: &BTreeMap<PinKey, (String, String)>,
    unpinned: &BTreeSet<PinKey>,
    dangling: &BTreeSet<PinKey>,
) -> PinRow {
    let key = (connector.to_string(), end.to_string(), pin.id.clone());
    PinRow {
        target: pin.id.clone(),
        at: pin.at.clone(),
        stale: stale.get(&key).cloned(),
        unpinned: unpinned.contains(&key),
        dangling: dangling.contains(&key),
    }
}

/// The node a structural problem belongs to, when its message names one we actually loaded.
/// A collision names its owners in the evidence instead and is handled by the caller.
fn problem_node(
    problem: &deccy::graph::Problem,
    nodes: &BTreeMap<String, VisNode>,
) -> Option<String> {
    let named = problem
        .message
        .strip_prefix("node ")
        .or_else(|| problem.message.strip_prefix("connector "))
        .and_then(|rest| rest.split_whitespace().next())?;
    nodes.contains_key(named).then(|| named.to_string())
}

impl Model {
    /// `load` split in two: the disk read, and the projection of one already-loaded `Graph`.
    fn project(root: PathBuf, graph: deccy::graph::Graph, vcs: deccy::vcs::Backend) -> Model {
        // Abbreviations must be unique against ghosts too, not just loaded nodes.
        let mut all_ids: Vec<String> = graph
            .nodes
            .keys()
            .chain(graph.dangling.iter().map(|entry| &entry.id))
            .cloned()
            .collect();
        all_ids.sort();
        all_ids.dedup();

        // All end-specific reports are keyed identically before any row is built.
        let mut stale_index: BTreeMap<PinKey, (String, String)> = BTreeMap::new();
        let mut stale_by_connector: BTreeMap<String, usize> = BTreeMap::new();
        for entry in &graph.stale {
            for pin in &entry.pins {
                stale_index.insert(
                    (entry.connector.clone(), pin.end.to_string(), pin.id.clone()),
                    (pin.expects.clone(), pin.has.clone()),
                );
                *stale_by_connector
                    .entry(entry.connector.clone())
                    .or_default() += 1;
            }
        }
        let mut unpinned_index: BTreeSet<PinKey> = BTreeSet::new();
        let mut unpinned_by_connector: BTreeMap<String, usize> = BTreeMap::new();
        for entry in &graph.unpinned {
            unpinned_index.insert((
                entry.connector.clone(),
                entry.end.to_string(),
                entry.id.clone(),
            ));
            *unpinned_by_connector
                .entry(entry.connector.clone())
                .or_default() += 1;
        }
        let mut dangling_index: BTreeSet<PinKey> = BTreeSet::new();
        let mut dangling_by_connector: BTreeMap<String, usize> = BTreeMap::new();
        let mut ghost_pinners: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for entry in &graph.dangling {
            dangling_index.insert((
                entry.connector.clone(),
                entry.end.to_string(),
                entry.id.clone(),
            ));
            *dangling_by_connector
                .entry(entry.connector.clone())
                .or_default() += 1;
            ghost_pinners
                .entry(entry.id.clone())
                .or_default()
                .insert(entry.connector.clone());
        }

        let mut drift_index: BTreeMap<EdgeKey, String> = BTreeMap::new();
        let mut drift_by_node: BTreeMap<String, usize> = BTreeMap::new();
        for entry in &graph.drift {
            drift_index.insert((entry.id.clone(), entry.path.clone()), entry.has.clone());
            *drift_by_node.entry(entry.id.clone()).or_default() += 1;
        }
        let mut missing_claim_index: BTreeMap<EdgeKey, String> = BTreeMap::new();
        let mut missing_claim_by_node: BTreeMap<String, usize> = BTreeMap::new();
        for entry in &graph.missing_claims {
            missing_claim_index
                .insert((entry.id.clone(), entry.path.clone()), entry.reason.clone());
            *missing_claim_by_node.entry(entry.id.clone()).or_default() += 1;
        }
        let missing_rationale: BTreeSet<&str> = graph
            .missing_rationales
            .iter()
            .map(|entry| entry.id.as_str())
            .collect();
        let orphans: BTreeSet<&str> = graph.orphans.iter().map(String::as_str).collect();
        let no_rationale: BTreeSet<&str> = graph.no_rationale.iter().map(String::as_str).collect();
        let broken: BTreeSet<&str> = graph
            .broken
            .iter()
            .map(|entry| entry.name.as_str())
            .collect();

        let mut in_cycle: BTreeSet<&str> = BTreeSet::new();
        let mut head_pairs: BTreeSet<EdgeKey> = BTreeSet::new();
        let mut tail_pairs: BTreeSet<EdgeKey> = BTreeSet::new();
        for (id, info) in &graph.nodes {
            if info.record.kind == deccy::record::Kind::Connector {
                for pin in &info.record.head {
                    head_pairs.insert((id.clone(), pin.id.clone()));
                }
                for pin in &info.record.tail {
                    tail_pairs.insert((id.clone(), pin.id.clone()));
                }
            }
        }
        let mut cycle_edge_keys: BTreeSet<EdgeKey> = BTreeSet::new();
        for cycle in &graph.cycles {
            for id in &cycle.ids {
                in_cycle.insert(id.as_str());
            }
            if cycle.ids.len() < 2 {
                continue;
            }
            for (index, from) in cycle.ids.iter().enumerate() {
                let to = &cycle.ids[(index + 1) % cycle.ids.len()];
                // Cycle steps are (connector, target): a head draws from → to,
                // while a tail draws the opposite pair to → from.
                if head_pairs.contains(&(from.clone(), to.clone())) {
                    cycle_edge_keys.insert((from.clone(), to.clone()));
                }
                if tail_pairs.contains(&(from.clone(), to.clone())) {
                    cycle_edge_keys.insert((to.clone(), from.clone()));
                }
            }
        }

        let mut nodes: BTreeMap<String, VisNode> = BTreeMap::new();
        let mut order = Vec::with_capacity(graph.nodes.len());
        for (id, info) in &graph.nodes {
            let claims = info
                .claims
                .iter()
                .map(|(path, at)| ClaimRow {
                    path: path.clone(),
                    at: at.clone(),
                    drift: drift_index.get(&(id.clone(), path.clone())).cloned(),
                    missing: missing_claim_index
                        .get(&(id.clone(), path.clone()))
                        .cloned(),
                })
                .collect();
            let head = info
                .record
                .head
                .iter()
                .map(|pin| {
                    pin_row(
                        id,
                        "head",
                        pin,
                        &stale_index,
                        &unpinned_index,
                        &dangling_index,
                    )
                })
                .collect();
            let tail = info
                .record
                .tail
                .iter()
                .map(|pin| {
                    pin_row(
                        id,
                        "tail",
                        pin,
                        &stale_index,
                        &unpinned_index,
                        &dangling_index,
                    )
                })
                .collect();
            let bad = Badness {
                stale: stale_by_connector.get(id).copied().unwrap_or(0),
                unpinned: unpinned_by_connector.get(id).copied().unwrap_or(0),
                dangling: dangling_by_connector.get(id).copied().unwrap_or(0),
                drift: drift_by_node.get(id).copied().unwrap_or(0),
                missing_claim: missing_claim_by_node.get(id).copied().unwrap_or(0),
                missing_rationale: missing_rationale.contains(id.as_str()),
                orphan: orphans.contains(id.as_str()),
                no_rationale: no_rationale.contains(id.as_str()),
                in_cycle: in_cycle.contains(id.as_str()),
                broken: broken.contains(id.as_str()),
            };
            nodes.insert(
                id.clone(),
                VisNode {
                    id: id.clone(),
                    short: deccy::ids::abbreviate(&all_ids, id),
                    kind: info.record.kind,
                    kind_type: info.record.kind_type.clone(),
                    title: info.record.title.clone(),
                    digest: info.digest.clone(),
                    rationale: info.rationale.clone(),
                    claims,
                    head,
                    tail,
                    bad,
                    findings: Vec::new(),
                },
            );
            order.push(id.clone());
        }
        // `Kind::Decision` precedes `Kind::Connector` explicitly, then id.
        order.sort_by(|left, right| {
            let rank = |id: &String| match nodes[id].kind {
                deccy::record::Kind::Decision => 0u8,
                deccy::record::Kind::Connector => 1u8,
            };
            rank(left).cmp(&rank(right)).then_with(|| left.cmp(right))
        });

        let mut edge_map: BTreeMap<EdgeKey, VisEdge> = BTreeMap::new();
        for (connector, info) in &graph.nodes {
            if info.record.kind != deccy::record::Kind::Connector {
                continue;
            }
            for (end_name, pins) in [
                ("head", info.record.head.as_slice()),
                ("tail", info.record.tail.as_slice()),
            ] {
                for pin in pins {
                    if pin.id == *connector {
                        continue; // self-pins are a flag, not an edge
                    }
                    let (from, to) = if end_name == "head" {
                        (connector.clone(), pin.id.clone())
                    } else {
                        (pin.id.clone(), connector.clone())
                    };
                    let key = (from.clone(), to.clone());
                    let pkey = (connector.clone(), end_name.to_string(), pin.id.clone());
                    let end = if end_name == "head" {
                        End::Head
                    } else {
                        End::Tail
                    };
                    let entry = edge_map.entry(key).or_insert_with(|| VisEdge {
                        from,
                        to,
                        ends: Vec::new(),
                        stale: false,
                        unpinned: false,
                        cycle: false,
                        dangling: false,
                    });
                    if !entry.ends.contains(&end) {
                        entry.ends.push(end);
                    }
                    entry.stale |= stale_index.contains_key(&pkey);
                    entry.unpinned |= unpinned_index.contains(&pkey);
                    entry.dangling |= dangling_index.contains(&pkey);
                }
            }
        }
        let mut edges: Vec<VisEdge> = edge_map.into_values().collect();
        for edge in &mut edges {
            edge.cycle = cycle_edge_keys.contains(&(edge.from.clone(), edge.to.clone()));
        }

        let ghosts = ghost_pinners
            .into_iter()
            .map(|(id, pinned_by)| {
                (
                    id.clone(),
                    Ghost {
                        short: deccy::ids::abbreviate(&all_ids, &id),
                        id,
                        pinned_by: pinned_by.into_iter().collect(),
                    },
                )
            })
            .collect();

        let mut findings = Vec::new();
        let mut push = |code: &str, line: String, level: Level, node: Option<String>| {
            findings.push(Finding {
                code: code.to_string(),
                line,
                level,
                node,
            });
        };
        for problem in &graph.problems {
            let line = problem.render();
            if problem.code == "collision" {
                // A collision's evidence is its owner node ids; names that are not loaded
                // nodes still get a finding, just without an owner to attach it to.
                let mut seen: BTreeSet<&str> = BTreeSet::new();
                for owner in &problem.evidence {
                    if !seen.insert(owner.as_str()) {
                        continue;
                    }
                    let node = nodes.contains_key(owner).then(|| owner.clone());
                    push("collision", line.clone(), Level::Problem, node);
                }
                continue;
            }
            let node = problem_node(problem, &nodes);
            // The view spells finding codes like `status` keys, with a hyphen; `deccy` names
            // this `validate` problem with an underscore. Normalise it once at the join so
            // every consumer of `Finding` sees one spelling.
            let code = match problem.code.as_str() {
                "missing_claim" => "missing-claim",
                other => other,
            };
            push(code, line, Level::Problem, node);
        }
        for entry in &graph.stale {
            let lines = entry.lines();
            for (index, pin) in entry.pins.iter().enumerate() {
                let line = lines.get(index + 1).cloned().unwrap_or_else(|| {
                    format!(
                        "{} {} expects {} has {}",
                        pin.end, pin.id, pin.expects, pin.has
                    )
                });
                push(
                    "stale",
                    line.trim_start().to_string(),
                    Level::WorkItem,
                    Some(entry.connector.clone()),
                );
            }
        }
        for entry in &graph.drift {
            push(
                "drift",
                entry.line(),
                Level::WorkItem,
                Some(entry.id.clone()),
            );
        }
        for id in &graph.orphans {
            push(
                "orphan",
                format!("orphan {id}"),
                Level::WorkItem,
                Some(id.clone()),
            );
        }
        for id in &graph.no_rationale {
            push(
                "no-rationale",
                format!("no-rationale {id}"),
                Level::WorkItem,
                Some(id.clone()),
            );
        }
        for (index, finding) in findings.iter().enumerate() {
            if let Some(id) = &finding.node {
                if let Some(node) = nodes.get_mut(id) {
                    node.findings.push(index);
                }
            }
        }

        let counts = Counts {
            nodes: graph.nodes.len(),
            decisions: graph
                .nodes
                .values()
                .filter(|info| info.record.kind == deccy::record::Kind::Decision)
                .count(),
            connectors: graph
                .nodes
                .values()
                .filter(|info| info.record.kind == deccy::record::Kind::Connector)
                .count(),
            stale: graph.stale.len(),
            drift: graph.drift.len(),
            collisions: graph
                .claim_owners
                .values()
                .filter(|owners| owners.len() > 1)
                .count(),
            orphans: graph.orphans.len(),
            no_rationale: graph.no_rationale.len(),
            missing_claims: graph.missing_claims.len(),
            missing_rationales: graph.missing_rationales.len(),
            unpinned: graph.unpinned.len(),
            dangling: graph.dangling.len(),
            cycles: graph.cycles.len(),
            broken: graph.broken.len(),
            conflicted: graph.conflicted.len(),
        };

        Model {
            root,
            vcs,
            nodes,
            order,
            edges,
            ghosts,
            findings,
            counts,
            // `project` alone has no VCS listing to classify: with no backend
            // there can be no conflicts, and with one the default is Clean.
            // `load` overwrites this with the classified state (Ready/Refused)
            // when its listing says more.
            conflicts: match vcs {
                deccy::vcs::Backend::None => crate::conflicts::ConflictState::NoVcs,
                _ => crate::conflicts::ConflictState::Clean,
            },
        }
    }

    /// One revision side as a model: every node from the snapshot, with the reports `derive` can
    /// compute from parsed records alone (claim owners, stale, unpinned, dangling, cycles, orphans,
    /// no-rationale). Disk-dependent reports (drift, missing claims, missing rationales, broken,
    /// conflicted) and structural problems are empty — a revision has no working tree to hash
    /// or validate.
    pub fn from_snapshot(
        root: impl AsRef<Path>,
        snapshot: &deccy::diff::Snapshot,
        vcs: deccy::vcs::Backend,
    ) -> Model {
        // A snapshot has already parsed every record and hashed its prose. Turn those nodes
        // into the same parsed-node input `Graph::load` derives from, then let `derive` answer
        // every report that needs no working tree. Nothing here touches a file.
        let nodes: BTreeMap<String, deccy::graph::NodeInfo> = snapshot
            .nodes
            .iter()
            .map(|(id, entry)| {
                (
                    id.clone(),
                    deccy::graph::NodeInfo {
                        id: id.clone(),
                        record: entry.node.record.clone(),
                        digest: entry.digest.clone(),
                        rationale: entry.node.record.rationale.clone(),
                        claims: entry.node.record.claims.clone(),
                    },
                )
            })
            .collect();
        let deccy::graph::Derived {
            claim_owners,
            stale,
            unpinned,
            dangling,
            cycles,
            orphans,
            no_rationale,
        } = deccy::graph::derive(&nodes, &BTreeSet::new());
        // `derive` reports the structural facts, but `validate` problems belong to a real
        // working tree. A revision has none to validate, so the CLI's problem assembler is not
        // re-implemented here; collisions, dangling pins, cycles and unpinned ends stay visible
        // as derived counts, ghosts and flags only.
        let problems = Vec::new();
        let graph = deccy::graph::Graph {
            nodes,
            claim_owners,
            stale,
            unpinned,
            dangling,
            cycles,
            orphans,
            no_rationale,
            drift: Vec::new(),
            missing_claims: Vec::new(),
            missing_rationales: Vec::new(),
            broken: Vec::new(),
            conflicted: Vec::new(),
            problems,
        };
        Self::project(root.as_ref().to_path_buf(), graph, vcs)
    }

    pub fn load(root: impl AsRef<Path>) -> Result<Model, LoadError> {
        let root = root.as_ref().to_path_buf();
        let path = std::env::var_os("PATH").unwrap_or_else(OsString::new);
        let vcs = deccy::vcs::detect(&root, path.as_os_str());
        match vcs {
            deccy::vcs::Backend::None => {
                let graph = deccy::graph::Graph::load(&root).map_err(LoadError::Refusal)?;
                Ok(Self::project(root, graph, vcs))
            }
            _ => match crate::conflicts::list(&root, vcs, path.as_os_str()) {
                Ok(paths) => {
                    let conflict_paths: Vec<String> =
                        paths.iter().map(|conflict| conflict.path.clone()).collect();
                    let graph = deccy::graph::Graph::load_with_conflicts(&root, &conflict_paths)
                        .map_err(LoadError::Refusal)?;
                    let rows = crate::conflicts::classify(&paths, &graph);
                    let conflict_state = if rows.is_empty() {
                        crate::conflicts::ConflictState::Clean
                    } else {
                        crate::conflicts::ConflictState::Ready(rows)
                    };
                    let mut model = Self::project(root, graph, vcs);
                    model.conflicts = conflict_state;
                    Ok(model)
                }
                Err(refusal) => {
                    let graph = deccy::graph::Graph::load(&root).map_err(LoadError::Refusal)?;
                    let mut model = Self::project(root, graph, vcs);
                    model.conflicts = crate::conflicts::ConflictState::Refused(refusal);
                    Ok(model)
                }
            },
        }
    }
}

/// The base model plus one card per node that exists only on the `from` side of a diff.
///
/// A removed node's facts come from the `from` snapshot's record: kind, type, title, digest,
/// rationale pointer, claims (no drift / missing — those are working-tree facts) and pins
/// (no stale / dangling derivation; a pin whose `at` is `"current"` is `unpinned`).
/// Its `bad` is default and its `findings` empty. Edges are appended for every pin of a removed
/// connector, skipping self-pins and merging into an existing `(from, to)` edge. Ghosts whose id
/// a removed card now replaces are dropped. `order` is re-sorted decisions, connectors, then id,
/// and every `short` is recomputed over nodes plus ghosts. `counts`, `findings`, `root` and `vcs`
/// are the base's. The function is pure: `base` is never mutated, and applying it twice equals
/// applying it once.
pub fn with_removed(base: &Model, from: &deccy::diff::Snapshot) -> Model {
    with_removed_snapshots(base, &[from])
}

/// Like [`with_removed`], but merges removed cards from several base snapshots.
///
/// Each snapshot contributes one card per id absent from `base`'s own nodes, with duplicate ids
/// across snapshots added once. Connector edges from every snapshot are merged by `(from, to)`
/// and end without duplicates. Ghosts replaced by a new card are pruned, `order` is re-sorted
/// and every `short` is recomputed once over nodes plus ghosts. An empty snapshot list returns
/// the base unchanged, and reapplying the same snapshots is idempotent.
pub fn with_removed_snapshots(base: &Model, from: &[&deccy::diff::Snapshot]) -> Model {
    let mut out = base.clone();
    let pin_row = |pin: &deccy::record::Pin| PinRow {
        target: pin.id.clone(),
        at: pin.at.clone(),
        stale: None,
        unpinned: pin.at == "current",
        dangling: false,
    };

    let mut added_ids: Vec<String> = Vec::new();
    let mut seen_ids: BTreeSet<String> = BTreeSet::new();
    for snapshot in from {
        // "From-only" is decided against the base's own nodes, never against the
        // accumulated snapshots: an id the working tree already owns keeps its card.
        let from_only: Vec<String> = snapshot
            .nodes
            .keys()
            .filter(|id| !base.nodes.contains_key(*id))
            .cloned()
            .collect();
        for id in &from_only {
            if seen_ids.insert(id.clone()) {
                added_ids.push(id.clone());
            }
            let Some(entry) = snapshot.nodes.get(id) else {
                continue;
            };
            if out.nodes.contains_key(id) {
                // A duplicate id across snapshots keeps the first card.
            } else {
                let record = &entry.node.record;
                out.nodes.insert(
                    id.clone(),
                    VisNode {
                        id: id.clone(),
                        // Filled in below, once every id the projection knows is settled.
                        short: String::new(),
                        kind: record.kind,
                        kind_type: record.kind_type.clone(),
                        title: record.title.clone(),
                        digest: entry.digest.clone(),
                        rationale: record.rationale.clone(),
                        claims: record
                            .claims
                            .iter()
                            .map(|(path, at)| ClaimRow {
                                path: path.clone(),
                                at: at.clone(),
                                drift: None,
                                missing: None,
                            })
                            .collect(),
                        head: record.head.iter().map(pin_row).collect(),
                        tail: record.tail.iter().map(pin_row).collect(),
                        bad: Badness::default(),
                        findings: Vec::new(),
                    },
                );
            }
            // A removed connector's pins draw the same pairs the working tree would have drawn.
            let record = &entry.node.record;
            if record.kind != deccy::record::Kind::Connector {
                continue;
            }
            for (end, pins) in [
                (End::Head, record.head.as_slice()),
                (End::Tail, record.tail.as_slice()),
            ] {
                for pin in pins {
                    if pin.id == *id {
                        continue; // self-pins are a flag, not an edge
                    }
                    let (from_id, to_id) = match end {
                        End::Head => (id.clone(), pin.id.clone()),
                        End::Tail => (pin.id.clone(), id.clone()),
                    };
                    let existing = out
                        .edges
                        .iter()
                        .position(|edge| edge.from == from_id && edge.to == to_id);
                    match existing {
                        // Merging only ever adds the end: an existing edge keeps its own flags.
                        Some(index) => {
                            if !out.edges[index].ends.contains(&end) {
                                out.edges[index].ends.push(end);
                            }
                        }
                        None => out.edges.push(VisEdge {
                            from: from_id,
                            to: to_id,
                            ends: vec![end],
                            stale: false,
                            unpinned: false,
                            cycle: false,
                            dangling: false,
                        }),
                    }
                }
            }
        }
    }

    if added_ids.is_empty() {
        return out;
    }

    // The card a removed id now has makes its ghost redundant; every other ghost stays.
    out.ghosts.retain(|id, _| !out.nodes.contains_key(id));

    out.order.extend(added_ids);
    let nodes = &out.nodes;
    out.order.sort_by(|left, right| {
        let rank = |id: &String| match nodes.get(id).map(|node| node.kind) {
            Some(deccy::record::Kind::Decision) => 0u8,
            Some(deccy::record::Kind::Connector) => 1u8,
            None => 2u8,
        };
        rank(left).cmp(&rank(right)).then_with(|| left.cmp(right))
    });

    // Abbreviations must stay unique against ghosts too, not just loaded nodes.
    let mut all_ids: Vec<String> = out.nodes.keys().chain(out.ghosts.keys()).cloned().collect();
    all_ids.sort();
    all_ids.dedup();
    for (id, node) in out.nodes.iter_mut() {
        node.short = deccy::ids::abbreviate(&all_ids, id);
    }
    for (id, ghost) in out.ghosts.iter_mut() {
        ghost.short = deccy::ids::abbreviate(&all_ids, id);
    }
    out
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicUsize, Ordering};

    use deccy::store::Node;

    use super::*;

    static NEXT_STORE: AtomicUsize = AtomicUsize::new(0);

    /// deccy ids are 32 reverse-hex characters (`k..z`), not 0-9a-f.
    fn id(letter: char) -> String {
        letter.to_string().repeat(32)
    }

    fn zero_digest() -> String {
        "0".repeat(64)
    }

    /// `id` plus every node directly connected by an edge, both directions.
    /// (The graph pane's copy is a UI module and is not compiled in Phase 1.)
    fn neighbours(model: &Model, id: &str) -> std::collections::BTreeSet<String> {
        let mut result = std::collections::BTreeSet::new();
        result.insert(id.to_string());
        for edge in &model.edges {
            if edge.from == id || edge.to == id {
                result.insert(edge.from.clone());
                result.insert(edge.to.clone());
            }
        }
        result
    }

    fn pin_json(id: &str, at: &str) -> String {
        format!("{{\"at\": \"{at}\", \"id\": \"{id}\"}}")
    }

    fn pins_json(items: &[String]) -> String {
        format!("[{}]", items.join(", "))
    }

    /// Hand-written record JSON with exactly the field names and shapes `Record::from_value`
    /// accepts. Decisions carry no ends; connectors carry both, even when empty.
    fn record_json(
        id: &str,
        kind: &str,
        kind_type: &str,
        title: &str,
        claims: &str,
        rationale: Option<&str>,
        head: &str,
        tail: &str,
    ) -> String {
        let rationale = match rationale {
            Some(pointer) => format!("\"{pointer}\""),
            None => "null".to_string(),
        };
        let ends = if kind == "connector" {
            format!(",\n  \"head\": {head},\n  \"tail\": {tail}")
        } else {
            String::new()
        };
        format!(
            "{{\n  \"claims\": {claims},\n  \"id\": \"{id}\",\n  \"kind\": \"{kind}\",\n  \"rationale\": {rationale},\n  \"title\": \"{title}\",\n  \"type\": \"{kind_type}\"{ends}\n}}\n"
        )
    }

    fn decision_json(id: &str, claims: &str, rationale: Option<&str>) -> String {
        record_json(
            id,
            "decision",
            "text",
            "A decision",
            claims,
            rationale,
            "[]",
            "[]",
        )
    }

    fn connector_json(id: &str, rationale: Option<&str>, head: &str, tail: &str) -> String {
        record_json(
            id,
            "connector",
            "non-contradiction",
            "A connector",
            "{}",
            rationale,
            head,
            tail,
        )
    }

    /// A fresh store under the process temp dir, removed on drop.
    struct Store {
        root: PathBuf,
    }

    impl Store {
        fn new(name: &str) -> Store {
            let unique = format!(
                "deccy-gui-model-{name}-{}-{}",
                std::process::id(),
                NEXT_STORE.fetch_add(1, Ordering::Relaxed)
            );
            let root = std::env::temp_dir().join(unique);
            if root.exists() {
                fs::remove_dir_all(&root).expect("remove stale temp store");
            }
            fs::create_dir_all(root.join(".deccy/nodes")).expect("create nodes dir");
            fs::create_dir_all(root.join(".deccy/rationale")).expect("create rationale dir");
            Store { root }
        }

        fn path(&self) -> &Path {
            &self.root
        }

        fn write_node(&self, id: &str, json: &str) {
            fs::write(
                self.root.join(".deccy/nodes").join(format!("{id}.json")),
                json,
            )
            .expect("write node record");
        }

        fn write_rationale(&self, name: &str, text: &str) {
            fs::write(self.root.join(".deccy/rationale").join(name), text)
                .expect("write rationale file");
        }

        fn write_claim(&self, path: &str, text: &str) {
            fs::write(self.root.join(path), text).expect("write claim file");
        }
    }

    impl Drop for Store {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    fn load(store: &Store) -> Model {
        Model::load(store.path()).unwrap_or_else(|error| panic!("load should succeed: {error}"))
    }

    fn digest_of(model: &Model, id: &str) -> String {
        model
            .nodes
            .get(id)
            .unwrap_or_else(|| panic!("node {id} missing from loaded model"))
            .digest
            .clone()
    }

    fn finding_lines(model: &Model) -> Vec<String> {
        model
            .findings
            .iter()
            .map(|finding| format!("[{}] {}", finding.code, finding.line))
            .collect()
    }

    #[test]
    fn missing_or_unreadable_store_is_refusal_not_panic() {
        let missing = Store::new("missing");
        fs::remove_dir_all(missing.path().join(".deccy/nodes")).expect("remove nodes dir");
        let error = match Model::load(missing.path()) {
            Ok(_) => panic!("a store without .deccy/nodes must not load"),
            Err(error) => error,
        };
        match error {
            LoadError::Refusal(refusal) => {
                let rendered = refusal.to_string();
                assert!(
                    rendered.contains(".deccy/nodes"),
                    "refusal should name the missing nodes dir, got: {rendered}"
                );
            }
        }

        let unreadable = Store::new("unreadable");
        fs::remove_dir_all(unreadable.path().join(".deccy/nodes")).expect("remove nodes dir");
        fs::write(unreadable.path().join(".deccy/nodes"), b"not a directory")
            .expect("make nodes a regular file");
        match Model::load(unreadable.path()) {
            Ok(_) => panic!("a nodes path that is a file must not load"),
            Err(LoadError::Refusal(refusal)) => {
                let rendered = refusal.to_string();
                assert!(
                    rendered.contains(".deccy/nodes"),
                    "refusal should name the unreadable nodes dir, got: {rendered}"
                );
            }
        }
    }

    #[test]
    fn one_decision_one_connector_yields_one_head_edge_and_unique_order() {
        let store = Store::new("one-edge");
        let decision = id('z');
        let connector = id('y');
        store.write_node(&decision, &decision_json(&decision, "{}", None));
        store.write_node(
            &connector,
            &connector_json(
                &connector,
                None,
                &pins_json(&[pin_json(&decision, &zero_digest())]),
                "[]",
            ),
        );

        let model = load(&store);
        assert_eq!(model.edges.len(), 1, "edges: {:#?}", model.edges);
        let edge = &model.edges[0];
        assert_eq!(edge.from, connector, "a head pin leaves the connector");
        assert_eq!(
            edge.to, decision,
            "a head pin enters the concluded decision"
        );
        assert_eq!(edge.ends, vec![End::Head], "ends: {:?}", edge.ends);

        assert_eq!(model.nodes.len(), 2, "nodes: {:?}", model.nodes.keys());
        assert_eq!(
            model.order.len(),
            model.nodes.len(),
            "order: {:?}",
            model.order
        );
        assert_eq!(
            model.order,
            vec![decision.clone(), connector.clone()],
            "decisions must precede connectors in left-rail order"
        );
        for node in model.nodes.values() {
            assert!(
                node.id.starts_with(&node.short),
                "short {} is not a prefix of {}",
                node.short,
                node.id
            );
            assert!(node.short.len() >= 8, "short id too short: {}", node.short);
        }
    }

    #[test]
    fn clean_store_has_no_findings_or_work_item_counts() {
        let store = Store::new("clean");
        let decision = id('z');
        let connector = id('y');
        store.write_rationale("a.md", "Why this holds.\n");
        store.write_rationale("b.md", "Why this links them.\n");
        store.write_node(
            &decision,
            &decision_json(&decision, "{}", Some("rationale/a.md")),
        );
        store.write_node(
            &connector,
            &connector_json(&connector, Some("rationale/b.md"), "[]", "[]"),
        );

        // A clean pin has to use the target's real digest; the model must not rehash it.
        let first = load(&store);
        let digest = digest_of(&first, &decision);
        store.write_node(
            &connector,
            &connector_json(
                &connector,
                Some("rationale/b.md"),
                &pins_json(&[pin_json(&decision, &digest)]),
                "[]",
            ),
        );

        let model = load(&store);
        let lines = finding_lines(&model);
        assert!(
            model.findings.is_empty(),
            "a clean store should have no findings, got: {lines:#?}"
        );
        for finding in &model.findings {
            let text = format!("{} {}", finding.code, finding.line).to_lowercase();
            for word in ["stale", "drift", "unpinned", "dangling"] {
                assert!(!text.contains(word), "clean store reported {word}: {text}");
            }
        }
        assert_eq!(model.counts.stale, 0, "counts: {:?}", model.counts);
        assert_eq!(model.counts.drift, 0, "counts: {:?}", model.counts);
        assert_eq!(model.counts.unpinned, 0, "counts: {:?}", model.counts);
        assert_eq!(model.counts.dangling, 0, "counts: {:?}", model.counts);
        assert_eq!(model.counts.nodes, 2, "counts: {:?}", model.counts);
        assert_eq!(model.counts.decisions, 1, "counts: {:?}", model.counts);
        assert_eq!(model.counts.connectors, 1, "counts: {:?}", model.counts);
    }

    #[test]
    fn stale_pin_maps_to_pin_row_edge_finding_and_count() {
        let store = Store::new("stale");
        let decision = id('z');
        let connector = id('y');
        store.write_node(&decision, &decision_json(&decision, "{}", None));
        store.write_node(
            &connector,
            &connector_json(
                &connector,
                None,
                &pins_json(&[pin_json(&decision, &zero_digest())]),
                "[]",
            ),
        );

        let model = load(&store);
        let row = model.nodes[&connector]
            .head
            .first()
            .unwrap_or_else(|| panic!("connector has no head pin row; nodes: {:#?}", model.nodes));
        assert_eq!(row.target, decision, "pin row target: {row:?}");
        let (expected, actual) = row
            .stale
            .as_ref()
            .unwrap_or_else(|| panic!("zero digest pin should be stale: {row:?}"));
        assert_eq!(expected, &zero_digest(), "stale expected digest: {row:?}");
        assert_eq!(
            actual,
            &digest_of(&model, &decision),
            "stale actual digest: {row:?}"
        );
        assert!(
            !row.unpinned && !row.dangling,
            "stale-only pin row: {row:?}"
        );

        assert!(
            model.edges[0].stale,
            "edge should be stale: {:#?}",
            model.edges
        );
        let stale: Vec<&Finding> = model
            .findings
            .iter()
            .filter(|finding| finding.code == "stale")
            .collect();
        assert_eq!(stale.len(), 1, "findings: {:#?}", finding_lines(&model));
        assert_eq!(
            stale[0].node.as_deref(),
            Some(connector.as_str()),
            "stale finding should belong to the connector: {:#?}",
            stale[0]
        );
        assert_eq!(model.counts.stale, 1, "counts: {:?}", model.counts);
    }

    #[test]
    fn unpinned_pin_is_unpinned_not_stale() {
        let store = Store::new("unpinned");
        let decision = id('z');
        let connector = id('y');
        store.write_node(&decision, &decision_json(&decision, "{}", None));
        store.write_node(
            &connector,
            &connector_json(
                &connector,
                None,
                &pins_json(&[pin_json(&decision, "current")]),
                "[]",
            ),
        );

        let model = load(&store);
        let row = &model.nodes[&connector].head[0];
        assert!(row.unpinned, "current pin should be unpinned: {row:?}");
        assert!(
            row.stale.is_none(),
            "current pin must not also be stale: {row:?}"
        );
        assert!(
            !row.dangling,
            "current pin to an existing node is not dangling: {row:?}"
        );
        assert!(
            model.edges[0].unpinned,
            "edge should be unpinned: {:#?}",
            model.edges
        );
        assert!(
            !model.edges[0].stale,
            "edge must not be stale: {:#?}",
            model.edges
        );

        let lines = finding_lines(&model);
        assert!(
            model.findings.iter().any(|finding| {
                finding.code == "unpinned" && finding.node.as_deref() == Some(connector.as_str())
            }),
            "expected an unpinned finding on {connector}, got: {lines:#?}"
        );
        assert!(
            !model
                .findings
                .iter()
                .any(|finding| finding.code == "stale"
                    || finding.line.to_lowercase().contains("stale")),
            "unpinned must not produce a stale finding, got: {lines:#?}"
        );
        assert_eq!(model.counts.unpinned, 1, "counts: {:?}", model.counts);
        assert_eq!(model.counts.stale, 0, "counts: {:?}", model.counts);
    }

    #[test]
    fn dangling_pin_creates_ghost_edge_and_finding() {
        let store = Store::new("dangling");
        let connector = id('y');
        let ghost_id = id('w');
        store.write_node(
            &connector,
            &connector_json(
                &connector,
                None,
                &pins_json(&[pin_json(&ghost_id, &zero_digest())]),
                "[]",
            ),
        );

        let model = load(&store);
        let row = &model.nodes[&connector].head[0];
        assert!(
            row.dangling,
            "pin to a missing id should be dangling: {row:?}"
        );
        assert!(
            row.stale.is_none(),
            "missing target cannot be stale: {row:?}"
        );
        assert!(
            model.edges[0].dangling,
            "edge should be dangling: {:#?}",
            model.edges
        );

        let ghost = model
            .ghosts
            .get(&ghost_id)
            .unwrap_or_else(|| panic!("missing ghost {ghost_id}; ghosts: {:#?}", model.ghosts));
        assert_eq!(ghost.id, ghost_id, "ghost id: {ghost:?}");
        assert!(
            ghost_id.starts_with(&ghost.short),
            "ghost short id is not a prefix: {ghost:?}"
        );
        assert_eq!(
            ghost.pinned_by,
            vec![connector.clone()],
            "ghost should name its pinner: {ghost:?}"
        );

        let lines = finding_lines(&model);
        assert!(
            model.findings.iter().any(|finding| {
                finding.code == "dangling" && finding.node.as_deref() == Some(connector.as_str())
            }),
            "expected a dangling finding on {connector}, got: {lines:#?}"
        );
        assert_eq!(model.counts.dangling, 1, "counts: {:?}", model.counts);
    }

    #[test]
    fn head_and_tail_pins_to_one_decision_are_two_opposite_edges() {
        let store = Store::new("dedupe");
        let decision = id('z');
        let connector = id('y');
        store.write_rationale("a.md", "Why this holds.\n");
        store.write_node(
            &decision,
            &decision_json(&decision, "{}", Some("rationale/a.md")),
        );
        store.write_node(&connector, &connector_json(&connector, None, "[]", "[]"));
        let digest = digest_of(&load(&store), &decision);
        let same_pin = pin_json(&decision, &digest);
        store.write_node(
            &connector,
            &connector_json(
                &connector,
                None,
                &pins_json(&[same_pin.clone()]),
                &pins_json(&[same_pin]),
            ),
        );

        let model = load(&store);
        assert_eq!(
            model.edges.len(),
            2,
            "head and tail pins to the same decision are opposite edges: {:#?}",
            model.edges
        );
        let tail = model
            .edges
            .iter()
            .find(|edge| edge.from == decision && edge.to == connector)
            .unwrap_or_else(|| {
                panic!(
                    "missing tail edge {decision} -> {connector}: {:#?}",
                    model.edges
                )
            });
        assert_eq!(
            tail.ends,
            vec![End::Tail],
            "tail edge ends: {:?}",
            tail.ends
        );
        let head = model
            .edges
            .iter()
            .find(|edge| edge.from == connector && edge.to == decision)
            .unwrap_or_else(|| {
                panic!(
                    "missing head edge {connector} -> {decision}: {:#?}",
                    model.edges
                )
            });
        assert_eq!(
            head.ends,
            vec![End::Head],
            "head edge ends: {:?}",
            head.ends
        );
        assert_eq!(
            model.nodes[&connector].head.len(),
            1,
            "head rows: {:#?}",
            model.nodes[&connector]
        );
        assert_eq!(
            model.nodes[&connector].tail.len(),
            1,
            "tail rows: {:#?}",
            model.nodes[&connector]
        );
    }

    #[test]
    fn drift_in_claim_file_maps_to_claim_row_finding_and_count() {
        let store = Store::new("drift");
        let decision = id('z');
        store.write_rationale("a.md", "Why this holds.\n");
        store.write_claim("alpha.md", "alpha\n");
        let recorded = deccy::canonical::blob_digest(b"alpha\n");
        let claims = format!("{{\"alpha.md\": \"{recorded}\"}}");
        store.write_node(
            &decision,
            &decision_json(&decision, &claims, Some("rationale/a.md")),
        );

        let before = load(&store);
        assert_eq!(
            before.counts.drift, 0,
            "counts before edit: {:?}",
            before.counts
        );
        store.write_claim("alpha.md", "alpha\nedited\n");

        let model = load(&store);
        let row = model.nodes[&decision]
            .claims
            .first()
            .unwrap_or_else(|| panic!("decision has no claim row: {:#?}", model.nodes));
        assert_eq!(row.path, "alpha.md", "claim row: {row:?}");
        assert_eq!(
            row.at, recorded,
            "claim row should keep the recorded digest: {row:?}"
        );
        assert!(
            row.drift.is_some(),
            "edited claim should have a drift digest: {row:?}"
        );
        assert!(row.missing.is_none(), "claim file still exists: {row:?}");

        let lines = finding_lines(&model);
        assert!(
            model.findings.iter().any(|finding| {
                finding.code == "drift" && finding.node.as_deref() == Some(decision.as_str())
            }),
            "expected a drift finding on {decision}, got: {lines:#?}"
        );
        assert_eq!(model.counts.drift, 1, "counts: {:?}", model.counts);
    }

    #[test]
    fn finding_indices_are_in_range_and_point_at_their_node_or_none() {
        let store = Store::new("indices");
        let decision = id('z');
        let connector = id('y');
        let ghost_id = id('w');
        store.write_claim("alpha.md", "alpha\n");
        let recorded = deccy::canonical::blob_digest(b"alpha\n");
        let claims = format!("{{\"alpha.md\": \"{recorded}\"}}");
        store.write_node(&decision, &decision_json(&decision, &claims, None));
        store.write_node(
            &connector,
            &connector_json(
                &connector,
                None,
                &pins_json(&[pin_json(&decision, &zero_digest())]),
                &pins_json(&[pin_json(&ghost_id, &zero_digest())]),
            ),
        );
        store.write_claim("alpha.md", "alpha\nedited\n");

        let model = load(&store);
        assert!(
            !model.findings.is_empty(),
            "fixture should produce findings"
        );
        for (node_id, node) in &model.nodes {
            for index in &node.findings {
                assert!(
                    *index < model.findings.len(),
                    "node {node_id} has out-of-range finding index {index} ({} findings)",
                    model.findings.len()
                );
                let owner = model.findings[*index].node.as_deref();
                assert!(
                    owner == Some(node_id.as_str()) || owner.is_none(),
                    "node {node_id} indexes finding {index} owned by {owner:?}: {:?}",
                    model.findings[*index]
                );
            }
        }
        for (index, finding) in model.findings.iter().enumerate() {
            if let Some(owner) = finding.node.as_deref() {
                let node = model
                    .nodes
                    .get(owner)
                    .unwrap_or_else(|| panic!("finding {index} names unknown node {owner}"));
                assert!(
                    node.findings.contains(&index),
                    "finding {index} owned by {owner} is not indexed on that node: {:?}",
                    node.findings
                );
            }
        }
    }

    #[test]
    fn all_work_item_categories_are_unique_and_counts_match_status() {
        let store = Store::new("all-categories");
        let stale_target = id('z'); // stale pin + drifting claim
        let unpinned_target = id('y');
        let connector = id('x');
        let orphan = id('w'); // orphan + no rationale
        let ghost_id = id('v');
        store.write_rationale("a.md", "A reason.\n");
        store.write_rationale("b.md", "B reason.\n");
        store.write_rationale("c.md", "C reason.\n");
        store.write_claim("alpha.md", "alpha\n");
        let recorded = deccy::canonical::blob_digest(b"alpha\n");
        let claims = format!("{{\"alpha.md\": \"{recorded}\"}}");
        store.write_node(
            &stale_target,
            &decision_json(&stale_target, &claims, Some("rationale/a.md")),
        );
        store.write_node(
            &unpinned_target,
            &decision_json(&unpinned_target, "{}", Some("rationale/b.md")),
        );
        store.write_node(&orphan, &decision_json(&orphan, "{}", None));
        let digest = digest_of(&load(&store), &stale_target);
        assert_ne!(
            digest,
            zero_digest(),
            "fixture needs a nonzero target digest"
        );
        store.write_node(
            &connector,
            &connector_json(
                &connector,
                Some("rationale/c.md"),
                &pins_json(&[
                    pin_json(&ghost_id, &zero_digest()),
                    pin_json(&unpinned_target, "current"),
                ]),
                &pins_json(&[pin_json(&stale_target, &zero_digest())]),
            ),
        );
        store.write_claim("alpha.md", "alpha\nedited\n");

        let model = load(&store);
        let owners = [
            ("stale", connector.as_str()),
            ("drift", stale_target.as_str()),
            ("unpinned", connector.as_str()),
            ("dangling", connector.as_str()),
            ("orphan", orphan.as_str()),
            ("no-rationale", orphan.as_str()),
        ];
        for (code, owner) in owners {
            let matching: Vec<&Finding> = model
                .findings
                .iter()
                .filter(|finding| finding.code == code)
                .collect();
            assert_eq!(
                matching.len(),
                1,
                "expected exactly one {code} finding, got: {:#?}",
                finding_lines(&model)
            );
            assert_eq!(
                matching[0].node.as_deref(),
                Some(owner),
                "wrong owner for {code}: {:?}",
                matching[0]
            );
        }
        assert_eq!(
            model.findings.len(),
            owners.len(),
            "unexpected extra findings: {:#?}",
            finding_lines(&model)
        );
        assert_eq!(
            model
                .findings
                .iter()
                .filter(|finding| finding.level == Level::Problem)
                .count(),
            2,
            "only validate problems are unpinned + dangling: {:#?}",
            finding_lines(&model)
        );
        assert_eq!(
            (
                model.nodes[&connector].bad.stale,
                model.nodes[&connector].bad.unpinned,
                model.nodes[&connector].bad.dangling
            ),
            (1, 1, 1)
        );
        assert_eq!(model.nodes[&stale_target].bad.drift, 1);
        assert!(model.nodes[&orphan].bad.orphan && model.nodes[&orphan].bad.no_rationale);

        // Recompute every key from status.rs's own counts() definition on the same fixture.
        let graph = deccy::graph::Graph::load(store.path()).expect("graph should load");
        let decisions = graph
            .nodes
            .values()
            .filter(|info| info.record.kind == deccy::record::Kind::Decision)
            .count();
        let connectors = graph
            .nodes
            .values()
            .filter(|info| info.record.kind == deccy::record::Kind::Connector)
            .count();
        let collisions = graph
            .claim_owners
            .values()
            .filter(|owners| owners.len() > 1)
            .count();
        let status_counts = vec![
            ("nodes", graph.nodes.len()),
            ("decisions", decisions),
            ("connectors", connectors),
            ("stale", graph.stale.len()),
            ("drift", graph.drift.len()),
            ("collisions", collisions),
            ("orphans", graph.orphans.len()),
            ("no-rationale", graph.no_rationale.len()),
            ("missing-claims", graph.missing_claims.len()),
            ("missing-rationales", graph.missing_rationales.len()),
            ("unpinned", graph.unpinned.len()),
            ("dangling", graph.dangling.len()),
            ("cycles", graph.cycles.len()),
            ("broken", graph.broken.len()),
            ("conflicted", graph.conflicted.len()),
        ];
        let model_counts = vec![
            ("nodes", model.counts.nodes),
            ("decisions", model.counts.decisions),
            ("connectors", model.counts.connectors),
            ("stale", model.counts.stale),
            ("drift", model.counts.drift),
            ("collisions", model.counts.collisions),
            ("orphans", model.counts.orphans),
            ("no-rationale", model.counts.no_rationale),
            ("missing-claims", model.counts.missing_claims),
            ("missing-rationales", model.counts.missing_rationales),
            ("unpinned", model.counts.unpinned),
            ("dangling", model.counts.dangling),
            ("cycles", model.counts.cycles),
            ("broken", model.counts.broken),
            ("conflicted", model.counts.conflicted),
        ];
        assert_eq!(model_counts, status_counts, "counts must mirror status.rs");
        assert_eq!(
            model,
            load(&store),
            "findings/edges/order/ghosts must be deterministic"
        );
    }

    #[test]
    fn ghost_short_is_unambiguous_against_real_node_shorts() {
        let store = Store::new("ghost-short");
        let decision = id('z');
        let ghost_id = format!("{}{}", "z".repeat(31), "y");
        let connector = id('x');
        store.write_rationale("a.md", "A reason.\n");
        store.write_rationale("c.md", "C reason.\n");
        store.write_node(
            &decision,
            &decision_json(&decision, "{}", Some("rationale/a.md")),
        );
        store.write_node(
            &connector,
            &connector_json(
                &connector,
                Some("rationale/c.md"),
                &pins_json(&[pin_json(&ghost_id, &zero_digest())]),
                "[]",
            ),
        );

        let model = load(&store);
        let ghost = &model.ghosts[&ghost_id];
        assert!(
            ghost_id.starts_with(&ghost.short),
            "ghost short must be a prefix: {ghost:?}"
        );
        for other in model.nodes.keys() {
            assert!(
                !other.starts_with(&ghost.short),
                "ghost short {:?} is ambiguous with node {other} (short {:?})",
                ghost.short,
                model.nodes[other].short
            );
        }
    }

    #[test]
    fn cycle_marks_every_edge_including_last_to_first() {
        let store = Store::new("cycle-edges");
        let x = id('z');
        let y = id('y');
        store.write_rationale("x.md", "X reason.\n");
        store.write_rationale("y.md", "Y reason.\n");
        store.write_node(&x, &connector_json(&x, Some("rationale/x.md"), "[]", "[]"));
        store.write_node(&y, &connector_json(&y, Some("rationale/y.md"), "[]", "[]"));
        store.write_node(
            &x,
            &connector_json(
                &x,
                Some("rationale/x.md"),
                &pins_json(&[pin_json(&y, &zero_digest())]),
                "[]",
            ),
        );
        // The last -> first step (y -> x) is a tail pin, so it draws x -> y just
        // like x's head pin to y does; both steps must mark that same drawn pair.
        store.write_node(
            &y,
            &connector_json(
                &y,
                Some("rationale/y.md"),
                "[]",
                &pins_json(&[pin_json(&x, &zero_digest())]),
            ),
        );

        let model = load(&store);
        assert_eq!(
            model.edges.len(),
            1,
            "head step x -> y and tail step y -> x draw the same pair: {:#?}",
            model.edges
        );
        let edge = &model.edges[0];
        assert_eq!(edge.from, x, "head step x -> y must draw x -> y: {edge:?}");
        assert_eq!(edge.to, y, "tail step y -> x must draw x -> y: {edge:?}");
        assert!(
            edge.ends.contains(&End::Head) && edge.ends.contains(&End::Tail),
            "both cycle steps must be represented on the drawn edge: {:?}",
            edge.ends
        );
        assert!(
            edge.cycle,
            "the edge for both cycle steps must be marked: {edge:?}"
        );
        assert!(model.nodes[&x].bad.in_cycle && model.nodes[&y].bad.in_cycle);
        let cycles: Vec<&Finding> = model
            .findings
            .iter()
            .filter(|finding| finding.code == "cycle")
            .collect();
        assert_eq!(cycles.len(), 1, "findings: {:#?}", finding_lines(&model));
        assert_eq!(cycles[0].level, Level::Problem);
        assert_eq!(model.counts.cycles, 1, "counts: {:?}", model.counts);
    }

    #[test]
    fn tail_and_head_pins_orient_edges_from_premise_through_connector_to_conclusion() {
        let store = Store::new("orientation");
        let premise = id('z');
        let connector = id('y');
        let conclusion = id('x');
        store.write_node(&premise, &decision_json(&premise, "{}", None));
        store.write_node(&conclusion, &decision_json(&conclusion, "{}", None));
        store.write_node(
            &connector,
            &connector_json(
                &connector,
                None,
                &pins_json(&[pin_json(&conclusion, &zero_digest())]),
                &pins_json(&[pin_json(&premise, &zero_digest())]),
            ),
        );

        let model = load(&store);
        assert_eq!(model.edges.len(), 2, "edges: {:#?}", model.edges);
        let tail = model
            .edges
            .iter()
            .find(|edge| edge.from == premise && edge.to == connector)
            .unwrap_or_else(|| {
                panic!(
                    "missing premise edge {premise} -> {connector}: {:#?}",
                    model.edges
                )
            });
        assert_eq!(
            tail.ends,
            vec![End::Tail],
            "premise edge ends: {:?}",
            tail.ends
        );
        let head = model
            .edges
            .iter()
            .find(|edge| edge.from == connector && edge.to == conclusion)
            .unwrap_or_else(|| {
                panic!(
                    "missing conclusion edge {connector} -> {conclusion}: {:#?}",
                    model.edges
                )
            });
        assert_eq!(
            head.ends,
            vec![End::Head],
            "conclusion edge ends: {:?}",
            head.ends
        );
        assert!(
            !model
                .edges
                .iter()
                .any(|edge| edge.from == conclusion && edge.to == connector),
            "the conclusion must not point back at the connector: {:#?}",
            model.edges
        );
    }

    #[test]
    fn chain_of_connectors_interleaves_layers() {
        let store = Store::new("chain");
        // deccy ids only use the reverse-hex alphabet k..z.
        let a = id('k');
        let b = id('m');
        let c = id('p');
        let d = id('r');
        let x = id('x');
        let y = id('y');
        for decision in [&a, &b, &c, &d] {
            store.write_node(decision, &decision_json(decision, "{}", None));
        }
        let first = load(&store);
        let clean_pin = |target: &str| pin_json(target, &digest_of(&first, target));
        store.write_node(
            &x,
            &connector_json(
                &x,
                None,
                &pins_json(&[clean_pin(&b)]),
                &pins_json(&[clean_pin(&a)]),
            ),
        );
        store.write_node(
            &y,
            &connector_json(
                &y,
                None,
                &pins_json(&[clean_pin(&c), clean_pin(&d)]),
                &pins_json(&[clean_pin(&b)]),
            ),
        );

        let model = load(&store);
        let result = crate::layout::layout(&model);
        let rank_of = |id: &str| {
            result
                .cards
                .iter()
                .find(|card| card.id == id)
                .unwrap_or_else(|| panic!("no card for {id}: {:#?}", result.cards))
                .rank
        };
        for (id, expected) in [(&a, 0), (&x, 1), (&b, 2), (&y, 3), (&c, 4), (&d, 4)] {
            assert_eq!(rank_of(id), expected, "rank of {id}: {:#?}", result.cards);
        }
        assert_eq!(
            rank_of(&c),
            rank_of(&d),
            "sibling conclusions share a layer"
        );
        for (from, to) in [(&a, &x), (&x, &b), (&b, &y), (&y, &c), (&y, &d)] {
            assert!(
                result
                    .edges
                    .iter()
                    .any(|edge| edge.from == *from && edge.to == *to),
                "missing layout edge {from} -> {to}: {:#?}",
                result.edges
            );
        }
    }

    #[test]
    fn dangling_head_pin_points_the_connector_at_the_ghost() {
        let store = Store::new("dangling-head");
        let connector = id('z');
        let ghost_id = id('w');
        store.write_node(
            &connector,
            &connector_json(
                &connector,
                None,
                &pins_json(&[pin_json(&ghost_id, &zero_digest())]),
                "[]",
            ),
        );

        let model = load(&store);
        assert_eq!(model.edges.len(), 1, "edges: {:#?}", model.edges);
        let edge = &model.edges[0];
        assert_eq!(
            edge.from, connector,
            "a head pin leaves the connector: {edge:?}"
        );
        assert_eq!(
            edge.to, ghost_id,
            "a head pin points at the ghost: {edge:?}"
        );
        assert_eq!(
            edge.ends,
            vec![End::Head],
            "head edge ends: {:?}",
            edge.ends
        );
        assert!(edge.dangling, "the ghost edge must be dangling: {edge:?}");
        let ghost = model
            .ghosts
            .get(&ghost_id)
            .unwrap_or_else(|| panic!("missing ghost {ghost_id}: {:#?}", model.ghosts));
        assert_eq!(ghost.id, ghost_id, "ghost id: {ghost:?}");
        assert_eq!(
            ghost.pinned_by,
            vec![connector.clone()],
            "the ghost should name its pinner: {ghost:?}"
        );
    }

    #[test]
    fn head_only_two_cycle_marks_both_drawn_edges() {
        let store = Store::new("head-only-cycle");
        let x = id('z');
        let y = id('y');
        store.write_rationale("x.md", "X reason.\n");
        store.write_rationale("y.md", "Y reason.\n");
        store.write_node(
            &x,
            &connector_json(
                &x,
                Some("rationale/x.md"),
                &pins_json(&[pin_json(&y, &zero_digest())]),
                "[]",
            ),
        );
        store.write_node(
            &y,
            &connector_json(
                &y,
                Some("rationale/y.md"),
                &pins_json(&[pin_json(&x, &zero_digest())]),
                "[]",
            ),
        );

        let model = load(&store);
        assert_eq!(model.edges.len(), 2, "edges: {:#?}", model.edges);
        for (from, to) in [(&x, &y), (&y, &x)] {
            let edge = model
                .edges
                .iter()
                .find(|edge| edge.from == *from && edge.to == *to)
                .unwrap_or_else(|| panic!("missing head edge {from} -> {to}: {:#?}", model.edges));
            assert_eq!(edge.ends, vec![End::Head], "edge {from} -> {to}: {edge:?}");
            assert!(
                edge.cycle,
                "head-only cycle step {from} -> {to} unmarked: {edge:?}"
            );
        }
        assert!(model.nodes[&x].bad.in_cycle && model.nodes[&y].bad.in_cycle);
        let cycles: Vec<&Finding> = model
            .findings
            .iter()
            .filter(|finding| finding.code == "cycle")
            .collect();
        assert_eq!(cycles.len(), 1, "findings: {:#?}", finding_lines(&model));
        assert_eq!(cycles[0].level, Level::Problem);
        assert_eq!(model.counts.cycles, 1, "counts: {:?}", model.counts);
    }

    #[test]
    fn tail_only_two_cycle_marks_both_drawn_edges() {
        let store = Store::new("tail-only-cycle");
        let x = id('z');
        let y = id('y');
        store.write_node(
            &x,
            &connector_json(&x, None, "[]", &pins_json(&[pin_json(&y, &zero_digest())])),
        );
        store.write_node(
            &y,
            &connector_json(&y, None, "[]", &pins_json(&[pin_json(&x, &zero_digest())])),
        );

        let model = load(&store);
        assert_eq!(model.edges.len(), 2, "edges: {:#?}", model.edges);
        for (from, to) in [(&x, &y), (&y, &x)] {
            let edge = model
                .edges
                .iter()
                .find(|edge| edge.from == *from && edge.to == *to)
                .unwrap_or_else(|| panic!("missing tail edge {from} -> {to}: {:#?}", model.edges));
            assert_eq!(edge.ends, vec![End::Tail], "edge {from} -> {to}: {edge:?}");
            assert!(
                edge.cycle,
                "tail-only cycle step {from} -> {to} unmarked: {edge:?}"
            );
        }
        assert!(model.nodes[&x].bad.in_cycle && model.nodes[&y].bad.in_cycle);
        assert_eq!(model.counts.cycles, 1, "counts: {:?}", model.counts);
    }

    // ---------------------------------------------------------------------------------------
    // The diff overlay's model projection: one card per node that exists only on the `from` side.

    /// The `from` side of a comparison, read through `deccy`'s own root loader.
    fn from_side(store: &Store) -> deccy::diff::Snapshot {
        deccy::verbs::diff::load_root(deccy::verbs::diff::Side::From, store.path()).unwrap_or_else(
            |error| {
                panic!(
                    "load {} as a from snapshot: {error}",
                    store.path().display()
                )
            },
        )
    }

    /// Load one store as the `to` side through `deccy`'s own root loader.
    fn to_side(store: &Store) -> deccy::diff::Snapshot {
        deccy::verbs::diff::load_root(deccy::verbs::diff::Side::To, store.path()).unwrap_or_else(
            |error| panic!("load {} as a to snapshot: {error}", store.path().display()),
        )
    }

    /// Every id a model abbreviates against: its nodes plus its ghosts, sorted and deduped.
    fn known_ids(model: &Model) -> Vec<String> {
        let mut ids: Vec<String> = model
            .nodes
            .keys()
            .chain(model.ghosts.keys())
            .cloned()
            .collect();
        ids.sort();
        ids.dedup();
        ids
    }

    /// A base store with `kept` (decision) and `check` (connector), and a `from` store holding
    /// the same two records plus the ids named by `from_only`.
    fn removed_fixture(name: &str, from_only: &[(&str, String)]) -> (Store, Store, String, String) {
        let base_store = Store::new(&format!("{name}-base"));
        let from_store = Store::new(&format!("{name}-from"));
        let kept = id('z');
        let check = id('y');
        for store in [&base_store, &from_store] {
            store.write_node(&kept, &decision_json(&kept, "{}", None));
            store.write_node(&check, &connector_json(&check, None, "[]", "[]"));
        }
        for (id, json) in from_only {
            from_store.write_node(id, json);
        }
        (base_store, from_store, kept, check)
    }

    #[test]
    fn with_removed_adds_one_card_per_from_only_id_with_the_records_own_facts() {
        let gone_decision = id('x');
        let gone_connector = id('w');
        let claim_hash = "a".repeat(64);
        let missing_target = id('v');

        let base_store = Store::new("removed-facts-base");
        let from_store = Store::new("removed-facts-from");
        let kept = id('z');
        let check = id('y');
        for store in [&base_store, &from_store] {
            store.write_node(&kept, &decision_json(&kept, "{}", None));
            store.write_node(&check, &connector_json(&check, None, "[]", "[]"));
        }
        from_store.write_rationale("gone.md", "why it was there\n");
        from_store.write_claim("gone.md", "gone\n");
        from_store.write_node(
            &gone_decision,
            &record_json(
                &gone_decision,
                "decision",
                "review-criteria",
                "Only on the from side",
                &format!("{{\"gone.md\": \"{claim_hash}\"}}"),
                Some("rationale/gone.md"),
                "[]",
                "[]",
            ),
        );
        from_store.write_node(
            &gone_connector,
            &record_json(
                &gone_connector,
                "connector",
                "ears",
                "Only on the from side too",
                "{}",
                None,
                &pins_json(&[pin_json(&kept, &zero_digest())]),
                // Ends are kept in id order: `v` before `x`.
                &pins_json(&[
                    pin_json(&missing_target, &zero_digest()),
                    pin_json(&gone_decision, "current"),
                ]),
            ),
        );

        let base = load(&base_store);
        let from = from_side(&from_store);
        let out = with_removed(&base, &from);

        assert_eq!(
            out.nodes.len(),
            base.nodes.len() + 2,
            "exactly one card per from-only id: {:?}",
            out.nodes.keys().collect::<Vec<_>>()
        );
        for id in [&gone_decision, &gone_connector] {
            assert!(
                out.nodes.contains_key(id),
                "the from-only id {id} must get a card: {:?}",
                out.nodes.keys().collect::<Vec<_>>()
            );
        }

        let entry = from
            .nodes
            .get(&gone_decision)
            .unwrap_or_else(|| panic!("the from snapshot holds {gone_decision}"));
        let record = &entry.node.record;
        let card = &out.nodes[&gone_decision];
        assert_eq!(card.id, gone_decision, "card id: {card:?}");
        assert_eq!(
            card.kind, record.kind,
            "kind comes from the from record: {card:?}"
        );
        assert_eq!(
            card.kind_type, record.kind_type,
            "type comes from the from record: {card:?}"
        );
        assert_eq!(
            card.title, record.title,
            "title comes from the from record: {card:?}"
        );
        assert_eq!(
            card.digest, entry.digest,
            "the digest is the from snapshot's own: {card:?}"
        );
        assert_eq!(
            card.rationale, record.rationale,
            "the rationale pointer comes from the from record: {card:?}"
        );
        assert_eq!(
            card.claims,
            vec![ClaimRow {
                path: "gone.md".to_string(),
                at: claim_hash.clone(),
                drift: None,
                missing: None,
            }],
            "a removed card's claims carry no drift and no missing: {:?}",
            card.claims
        );
        assert!(
            card.head.is_empty() && card.tail.is_empty(),
            "a removed decision has no ends: {card:?}"
        );
        assert_eq!(card.bad, Badness::default(), "bad is default: {card:?}");
        assert!(card.findings.is_empty(), "findings are empty: {card:?}");

        let connector = &out.nodes[&gone_connector];
        let connector_record = &from.nodes[&gone_connector].node.record;
        assert_eq!(connector.kind, deccy::record::Kind::Connector);
        assert_eq!(connector.kind_type, connector_record.kind_type);
        assert_eq!(connector.title, connector_record.title);
        assert_eq!(connector.digest, from.nodes[&gone_connector].digest);
        assert_eq!(connector.bad, Badness::default());
        assert!(connector.findings.is_empty());
        assert_eq!(connector.head.len(), 1, "head rows: {:?}", connector.head);
        let head = &connector.head[0];
        assert_eq!(head.target, kept, "head row target: {head:?}");
        assert_eq!(
            head.at,
            zero_digest(),
            "head row keeps the pin's own `at`: {head:?}"
        );
        assert!(
            head.stale.is_none() && !head.unpinned && !head.dangling,
            "a removed card's pins are never derived: {head:?}"
        );

        let current = connector
            .tail
            .iter()
            .find(|row| row.target == gone_decision)
            .unwrap_or_else(|| panic!("no tail row for {gone_decision}: {:?}", connector.tail));
        assert_eq!(
            current.at, "current",
            "tail row keeps the pin's own `at`: {current:?}"
        );
        assert!(
            current.unpinned,
            "a \"current\" pin is reported unpinned: {current:?}"
        );
        assert!(
            current.stale.is_none() && !current.dangling,
            "a \"current\" pin is neither stale nor dangling: {current:?}"
        );

        let dangling = connector
            .tail
            .iter()
            .find(|row| row.target == missing_target)
            .unwrap_or_else(|| panic!("no tail row for {missing_target}: {:?}", connector.tail));
        assert!(
            !dangling.dangling && dangling.stale.is_none() && !dangling.unpinned,
            "a pin to an id nobody provides is not derived as dangling: {dangling:?}"
        );

        for (id, node) in &base.nodes {
            let after = out
                .nodes
                .get(id)
                .unwrap_or_else(|| panic!("base node {id} disappeared"));
            let mut expected = node.clone();
            expected.short = after.short.clone();
            assert_eq!(
                after, &expected,
                "base node {id} must keep every fact but its abbreviation"
            );
        }
    }

    #[test]
    fn with_removed_appends_an_edge_per_pin_of_a_removed_connector() {
        let kept = id('z');
        let other = id('y');
        let check = id('x');
        let gone = id('w');

        let base_store = Store::new("removed-edges-base");
        let from_store = Store::new("removed-edges-from");
        // The working tree's connector head-pins `kept` and tail-pins `gone`, so the base
        // already draws (check -> kept) and (gone -> check).
        let check_json = connector_json(
            &check,
            None,
            &pins_json(&[pin_json(&kept, &zero_digest())]),
            &pins_json(&[pin_json(&gone, &zero_digest())]),
        );
        base_store.write_node(&kept, &decision_json(&kept, "{}", None));
        base_store.write_node(&other, &decision_json(&other, "{}", None));
        base_store.write_node(&check, &check_json);

        from_store.write_node(&kept, &decision_json(&kept, "{}", None));
        from_store.write_node(&other, &decision_json(&other, "{}", None));
        from_store.write_node(&check, &check_json);
        // A removed connector: a self-pin, a head pin that draws the pair the base already
        // draws, a head pin to a fresh target and a tail pin to `kept`.
        from_store.write_node(
            &gone,
            &record_json(
                &gone,
                "connector",
                "non-contradiction",
                "Only on the from side",
                "{}",
                None,
                // Ends are kept in id order: w (self), x, y.
                &pins_json(&[
                    pin_json(&gone, &zero_digest()),
                    pin_json(&check, &zero_digest()),
                    pin_json(&other, &zero_digest()),
                ]),
                &pins_json(&[pin_json(&kept, &zero_digest())]),
            ),
        );

        let base = load(&base_store);
        let from = from_side(&from_store);
        assert!(
            base.ghosts.contains_key(&gone),
            "the working tree sees the removed id as a ghost: {:?}",
            base.ghosts
        );
        let base_edge = |from_id: &str, to_id: &str| {
            base.edges
                .iter()
                .find(|edge| edge.from == from_id && edge.to == to_id)
                .unwrap_or_else(|| {
                    panic!("base has no edge {from_id} -> {to_id}: {:#?}", base.edges)
                })
                .clone()
        };

        let out = with_removed(&base, &from);
        assert_eq!(
            out.edges.len(),
            base.edges.len() + 2,
            "two new pairs, one merged and one self-pin skipped: {:#?}",
            out.edges
        );

        let mut pairs: Vec<(String, String)> = out
            .edges
            .iter()
            .map(|edge| (edge.from.clone(), edge.to.clone()))
            .collect();
        let unique = {
            let mut sorted = pairs.clone();
            sorted.sort();
            sorted.dedup();
            sorted
        };
        pairs.sort();
        assert_eq!(
            pairs, unique,
            "no (from, to) pair may be drawn twice: {:#?}",
            out.edges
        );

        let edge_of = |from_id: &str, to_id: &str| {
            out.edges
                .iter()
                .find(|edge| edge.from == from_id && edge.to == to_id)
                .unwrap_or_else(|| panic!("no edge {from_id} -> {to_id}: {:#?}", out.edges))
        };
        assert_eq!(
            edge_of(&gone, &other).ends,
            vec![End::Head],
            "a head pin runs connector -> target: {:#?}",
            out.edges
        );
        assert_eq!(
            edge_of(&kept, &gone).ends,
            vec![End::Tail],
            "a tail pin runs target -> connector: {:#?}",
            out.edges
        );
        assert!(
            !out.edges
                .iter()
                .any(|edge| edge.from == gone && edge.to == gone),
            "a self-pin is a flag, not an edge: {:#?}",
            out.edges
        );

        // The pair the base already drew is merged into, never duplicated, and its flags are
        // the base's own.
        let merged = edge_of(&gone, &check);
        let original = base_edge(&gone, &check);
        assert_eq!(merged.from, original.from, "merged edge: {merged:?}");
        assert_eq!(merged.to, original.to, "merged edge: {merged:?}");
        assert_eq!(
            (merged.stale, merged.unpinned, merged.cycle, merged.dangling),
            (
                original.stale,
                original.unpinned,
                original.cycle,
                original.dangling
            ),
            "merging must never alter an existing edge's flags: {merged:?} vs {original:?}"
        );
        assert_eq!(
            edge_of(&check, &kept),
            &base_edge(&check, &kept),
            "an untouched base edge stays exactly as it was"
        );
    }

    #[test]
    fn with_removed_drops_the_ghost_a_removed_card_replaces_and_keeps_the_rest() {
        let check = id('z');
        let replaced = id('y');
        let still_missing = id('x');

        let base_store = Store::new("removed-ghosts-base");
        let from_store = Store::new("removed-ghosts-from");
        let check_json = connector_json(
            &check,
            None,
            // Ends are kept in id order: x before y.
            &pins_json(&[
                pin_json(&still_missing, &zero_digest()),
                pin_json(&replaced, &zero_digest()),
            ]),
            "[]",
        );
        base_store.write_node(&check, &check_json);
        from_store.write_node(&check, &check_json);
        from_store.write_node(&replaced, &decision_json(&replaced, "{}", None));

        let base = load(&base_store);
        let from = from_side(&from_store);
        assert_eq!(
            base.ghosts.keys().cloned().collect::<Vec<_>>(),
            vec![still_missing.clone(), replaced.clone()],
            "the fixture must start with two ghosts: {:#?}",
            base.ghosts
        );

        let out = with_removed(&base, &from);
        assert!(
            out.nodes.contains_key(&replaced),
            "the removed id becomes a card: {:?}",
            out.nodes.keys().collect::<Vec<_>>()
        );
        assert!(
            !out.ghosts.contains_key(&replaced),
            "the ghost a removed card replaces is dropped: {:#?}",
            out.ghosts
        );
        assert!(
            out.ghosts.contains_key(&still_missing),
            "every other ghost is kept: {:#?}",
            out.ghosts
        );
        assert_eq!(
            out.ghosts.len(),
            1,
            "exactly one ghost survives: {:#?}",
            out.ghosts
        );
    }

    #[test]
    fn with_removed_keeps_the_bases_counts_findings_root_and_vcs_and_never_mutates_the_base() {
        let target = id('z');
        let check = id('y');
        let gone = id('x');

        let base_store = Store::new("removed-pure-base");
        let from_store = Store::new("removed-pure-from");
        base_store.write_rationale("a.md", "A reason.\n");
        base_store.write_claim("alpha.md", "alpha\n");
        let recorded = deccy::canonical::blob_digest(b"alpha\n");
        let claims = format!("{{\"alpha.md\": \"{recorded}\"}}");
        let target_json = decision_json(&target, &claims, Some("rationale/a.md"));
        let check_json = connector_json(
            &check,
            None,
            &pins_json(&[pin_json(&target, &zero_digest())]),
            "[]",
        );
        for store in [&base_store, &from_store] {
            store.write_rationale("a.md", "A reason.\n");
            store.write_claim("alpha.md", "alpha\n");
            store.write_node(&target, &target_json);
            store.write_node(&check, &check_json);
        }
        from_store.write_node(&gone, &decision_json(&gone, "{}", None));
        // A drifting claim so the base carries a non-empty findings list.
        base_store.write_claim("alpha.md", "alpha\nedited\n");

        let base = load(&base_store);
        let before = base.clone();
        assert!(
            !base.findings.is_empty(),
            "the fixture must produce findings: {:#?}",
            finding_lines(&base)
        );
        let from = from_side(&from_store);

        let out = with_removed(&base, &from);

        assert!(
            out.nodes.contains_key(&gone),
            "the projection really did add the from-only card: {:?}",
            out.nodes.keys().collect::<Vec<_>>()
        );
        assert_eq!(out.counts, before.counts, "counts are the base's");
        assert_eq!(out.findings, before.findings, "findings are the base's");
        assert_eq!(out.root, before.root, "root is the base's");
        assert_eq!(out.vcs, before.vcs, "vcs is the base's");
        assert_eq!(
            base, before,
            "with_removed is pure: the base it was handed is never mutated"
        );
    }

    #[test]
    fn with_removed_sorts_order_and_recomputes_every_short_over_nodes_and_ghosts() {
        let decision = id('z');
        let connector = id('y');
        let ghost = id('w');
        // 31 `z` then a `y`: shares every prefix with `decision` up to the last character.
        let removed_decision = format!("{}{}", "z".repeat(31), "y");
        let removed_connector = id('x');

        let base_store = Store::new("removed-order-base");
        let from_store = Store::new("removed-order-from");
        let check_record = connector_json(
            &connector,
            None,
            "[]",
            &pins_json(&[pin_json(&ghost, &zero_digest())]),
        );
        for store in [&base_store, &from_store] {
            store.write_node(&decision, &decision_json(&decision, "{}", None));
            store.write_node(&connector, &check_record);
        }
        from_store.write_node(
            &removed_decision,
            &decision_json(&removed_decision, "{}", None),
        );
        from_store.write_node(
            &removed_connector,
            &connector_json(&removed_connector, None, "[]", "[]"),
        );

        let base = load(&base_store);
        let from = from_side(&from_store);
        assert_eq!(
            base.nodes[&decision].short, "zzzzzzzz",
            "the fixture's base abbreviation must be the 8-character minimum: {:?}",
            base.nodes[&decision].short
        );

        let out = with_removed(&base, &from);
        assert_eq!(
            out.order,
            vec![
                removed_decision.clone(),
                decision.clone(),
                removed_connector.clone(),
                connector.clone(),
            ],
            "order is decisions, then connectors, then id"
        );
        assert_eq!(
            out.nodes[&decision].short,
            "z".repeat(32),
            "the removed id lengthened this abbreviation: {:?}",
            out.nodes[&decision].short
        );

        let known = known_ids(&out);
        for (id, node) in &out.nodes {
            assert_eq!(
                node.short,
                deccy::ids::abbreviate(&known, id),
                "node {id} must be abbreviated over nodes plus ghosts"
            );
        }
        for (id, entry) in &out.ghosts {
            assert_eq!(
                entry.short,
                deccy::ids::abbreviate(&known, id),
                "ghost {id} must be abbreviated over nodes plus ghosts"
            );
        }
    }

    #[test]
    fn with_removed_is_idempotent_and_answers_the_base_for_an_empty_from_side() {
        let kept = id('z');
        let check = id('y');
        let gone = id('x');

        let (base_store, from_store, _, _) = removed_fixture(
            "removed-idempotent",
            &[(&gone, decision_json(&gone, "{}", None))],
        );
        assert_eq!(load(&base_store).nodes.len(), 2, "fixture: two base nodes");
        let base = load(&base_store);
        let from = from_side(&from_store);
        assert!(
            from.nodes.contains_key(&gone),
            "the from side must hold the removed id: {:?}",
            from.nodes.keys().collect::<Vec<_>>()
        );

        assert_eq!(
            with_removed(&base, &deccy::diff::Snapshot::new()),
            base,
            "an empty from side leaves the base alone"
        );

        let once = with_removed(&base, &from);
        assert!(
            once.nodes.contains_key(&gone),
            "the first application adds the removed card"
        );
        assert_eq!(
            with_removed(&once, &from),
            once,
            "applying it twice equals applying it once"
        );
    }

    #[test]
    fn with_removed_keeps_the_edge_of_a_connector_that_already_pins_a_removed_id() {
        let check = id('z');
        let gone = id('y');

        let base_store = Store::new("removed-ghost-edge-base");
        let from_store = Store::new("removed-ghost-edge-from");
        let check_json = connector_json(
            &check,
            None,
            &pins_json(&[pin_json(&gone, &zero_digest())]),
            "[]",
        );
        base_store.write_node(&check, &check_json);
        from_store.write_node(&check, &check_json);
        from_store.write_node(&gone, &decision_json(&gone, "{}", None));

        let base = load(&base_store);
        let from = from_side(&from_store);
        assert!(
            base.ghosts.contains_key(&gone),
            "the working tree sees the removed id as a ghost: {:#?}",
            base.ghosts
        );
        let original = base
            .edges
            .iter()
            .find(|edge| edge.from == check && edge.to == gone)
            .unwrap_or_else(|| panic!("base has no edge {check} -> {gone}: {:#?}", base.edges))
            .clone();

        let out = with_removed(&base, &from);
        assert!(
            !out.ghosts.contains_key(&gone),
            "the ghost goes: {:#?}",
            out.ghosts
        );
        assert!(
            out.nodes.contains_key(&gone),
            "the removed id becomes a card: {:?}",
            out.nodes.keys().collect::<Vec<_>>()
        );
        let kept = out
            .edges
            .iter()
            .find(|edge| edge.from == check && edge.to == gone)
            .unwrap_or_else(|| panic!("the edge {check} -> {gone} must stay: {:#?}", out.edges));
        assert_eq!(
            kept, &original,
            "the edge the working tree already drew stays exactly as it was"
        );
    }

    // ---------------------------------------------------------------------------------------
    // Judge additions: adversarial counterexamples for `with_removed`.

    #[test]
    fn with_removed_mints_no_ghost_and_no_card_for_a_pin_nobody_owns() {
        let kept = id('z');
        let check = id('y');
        let gone = id('x');
        let nowhere = id('w');

        let base_store = Store::new("judge-nowhere-base");
        let from_store = Store::new("judge-nowhere-from");
        for store in [&base_store, &from_store] {
            store.write_node(&kept, &decision_json(&kept, "{}", None));
            store.write_node(&check, &connector_json(&check, None, "[]", "[]"));
        }
        // A removed connector whose only pin names an id neither side holds.
        from_store.write_node(
            &gone,
            &record_json(
                &gone,
                "connector",
                "non-contradiction",
                "Removed connector",
                "{}",
                None,
                &pins_json(&[pin_json(&nowhere, &zero_digest())]),
                "[]",
            ),
        );

        let base = load(&base_store);
        let from = from_side(&from_store);
        let out = with_removed(&base, &from);

        let edge = out
            .edges
            .iter()
            .find(|edge| edge.from == gone && edge.to == nowhere)
            .unwrap_or_else(|| panic!("the pin must still be an edge: {:#?}", out.edges));
        assert_eq!(
            edge.ends,
            vec![End::Head],
            "a head pin runs connector -> target"
        );
        assert!(
            !out.nodes.contains_key(&nowhere),
            "no card is minted for a pin target nobody owns: {:?}",
            out.nodes.keys().collect::<Vec<_>>()
        );
        assert!(
            !out.ghosts.contains_key(&nowhere),
            "no ghost is minted either — ghosts are the base's own: {:#?}",
            out.ghosts
        );
        assert_eq!(
            out.ghosts, base.ghosts,
            "the base's ghost set is untouched by a pin to an unknown id"
        );

        // `layout::build` drops an edge whose endpoint has no card, so the pin is invisible.
        let layout = crate::layout::layout(&out);
        assert!(
            !layout
                .edges
                .iter()
                .any(|edge| edge.from == gone && edge.to == nowhere),
            "the layout must skip the unresolvable edge rather than panic: {:#?}",
            layout.edges
        );
        assert!(
            layout.cards.iter().any(|card| card.id == gone),
            "the removed connector's own card is still laid out: {:#?}",
            layout.cards
        );
    }

    #[test]
    fn with_removed_mints_no_edge_for_a_removed_connector_whose_pins_are_all_self_pins() {
        let kept = id('z');
        let gone = id('x');

        let base_store = Store::new("judge-selfpin-base");
        let from_store = Store::new("judge-selfpin-from");
        for store in [&base_store, &from_store] {
            store.write_node(&kept, &decision_json(&kept, "{}", None));
        }
        from_store.write_node(
            &gone,
            &record_json(
                &gone,
                "connector",
                "non-contradiction",
                "Only self pins",
                "{}",
                None,
                &pins_json(&[pin_json(&gone, &zero_digest())]),
                &pins_json(&[pin_json(&gone, "current")]),
            ),
        );

        let base = load(&base_store);
        let from = from_side(&from_store);
        let out = with_removed(&base, &from);

        assert_eq!(out.edges, base.edges, "a self pin is a flag, not an edge");
        let card = &out.nodes[&gone];
        assert_eq!(
            card.head.len(),
            1,
            "the head row is still carried: {card:?}"
        );
        assert_eq!(
            card.tail.len(),
            1,
            "the tail row is still carried: {card:?}"
        );
        assert_eq!(card.head[0].target, gone);
        assert!(!card.head[0].unpinned && !card.head[0].dangling);
        assert!(card.head[0].stale.is_none());
        assert!(
            card.tail[0].unpinned,
            "an `at == \"current\"` self pin is still reported unpinned: {card:?}"
        );
        assert_eq!(with_removed(&out, &from), out, "still idempotent");
    }

    #[test]
    fn with_removed_adds_a_card_that_no_edge_touches() {
        let kept = id('z');
        let gone = id('x');

        let base_store = Store::new("judge-lonely-base");
        let from_store = Store::new("judge-lonely-from");
        for store in [&base_store, &from_store] {
            store.write_node(&kept, &decision_json(&kept, "{}", None));
        }
        from_store.write_node(&gone, &decision_json(&gone, "{}", None));

        let base = load(&base_store);
        let from = from_side(&from_store);
        let out = with_removed(&base, &from);

        assert_eq!(out.edges, base.edges, "nothing connects the new card");
        let layout = crate::layout::layout(&out);
        let card = layout
            .cards
            .iter()
            .find(|card| card.id == gone)
            .unwrap_or_else(|| panic!("the lonely card must be laid out: {:#?}", layout.cards));
        assert!(!card.ghost, "it is a real card, not a ghost");
        assert_eq!(card.rank, 0, "an unconnected card sits in the first rank");
        assert_eq!(
            neighbours(&out, &gone),
            std::collections::BTreeSet::from([gone.clone()]),
            "its neighbourhood is itself"
        );
    }

    #[test]
    fn with_removed_projects_hundreds_of_from_only_ids_without_duplicating_order() {
        let kept = id('z');
        let base_store = Store::new("judge-many-base");
        let from_store = Store::new("judge-many-from");
        for store in [&base_store, &from_store] {
            store.write_node(&kept, &decision_json(&kept, "{}", None));
        }
        // 400 distinct 32-character reverse-hex ids.
        let alphabet: Vec<char> = "klmnopqrstuvwxyz".chars().collect();
        let mut ids: Vec<String> = Vec::new();
        for a in &alphabet {
            for b in &alphabet {
                for c in &alphabet {
                    let mut value = String::new();
                    for _ in 0..30 {
                        value.push(*a);
                    }
                    value.push(*b);
                    value.push(*c);
                    ids.push(value);
                }
            }
        }
        ids.truncate(400);
        for value in &ids {
            from_store.write_node(value, &decision_json(value, "{}", None));
        }

        let base = load(&base_store);
        let from = from_side(&from_store);
        let out = with_removed(&base, &from);

        assert_eq!(out.nodes.len(), base.nodes.len() + ids.len());
        assert_eq!(
            out.order.len(),
            out.nodes.len(),
            "order names every node once"
        );
        let mut unique = out.order.clone();
        unique.sort();
        unique.dedup();
        assert_eq!(
            unique.len(),
            out.order.len(),
            "order carries no duplicate: {out:?}"
        );
        let known = known_ids(&out);
        for (id, node) in &out.nodes {
            assert_eq!(
                node.short,
                deccy::ids::abbreviate(&known, id),
                "every abbreviation stays unique over nodes plus ghosts ({id})"
            );
        }
        assert_eq!(with_removed(&out, &from), out, "still idempotent at scale");
    }

    #[test]
    fn with_removed_keeps_the_base_edge_when_a_removed_connector_was_a_base_ghost() {
        let check = id('z');
        let other = id('x');
        let gone = id('y');

        let base_store = Store::new("judge-ghostpin-base");
        let from_store = Store::new("judge-ghostpin-from");
        // The working tree's connector head-pins `gone`, so the base already draws a ghost
        // card and a (check -> gone) edge.
        let check_json = connector_json(
            &check,
            None,
            &pins_json(&[pin_json(&gone, &zero_digest())]),
            "[]",
        );
        for store in [&base_store, &from_store] {
            store.write_node(&check, &check_json);
            store.write_node(&other, &decision_json(&other, "{}", None));
        }
        // On the from side the removed id is itself a connector that head-pins `check`.
        from_store.write_node(
            &gone,
            &record_json(
                &gone,
                "connector",
                "non-contradiction",
                "Removed connector that used to be a ghost",
                "{}",
                None,
                &pins_json(&[pin_json(&check, &zero_digest())]),
                "[]",
            ),
        );

        let base = load(&base_store);
        assert!(
            base.ghosts.contains_key(&gone),
            "fixture: the working tree sees a ghost: {:#?}",
            base.ghosts
        );
        let base_edge = base
            .edges
            .iter()
            .find(|edge| edge.from == check && edge.to == gone)
            .cloned()
            .unwrap_or_else(|| panic!("base must draw check -> gone: {:#?}", base.edges));

        let from = from_side(&from_store);
        let out = with_removed(&base, &from);

        assert!(!out.ghosts.contains_key(&gone), "the ghost is replaced");
        assert!(out.nodes.contains_key(&gone), "by a real card");
        assert_eq!(
            out.edges
                .iter()
                .find(|edge| edge.from == check && edge.to == gone),
            Some(&base_edge),
            "the edge the working tree already drew keeps every flag"
        );
        let minted = out
            .edges
            .iter()
            .find(|edge| edge.from == gone && edge.to == check)
            .unwrap_or_else(|| {
                panic!(
                    "the removed connector's own pin is an edge: {:#?}",
                    out.edges
                )
            });
        assert_eq!(minted.ends, vec![End::Head]);
        assert!(
            !minted.stale && !minted.unpinned && !minted.cycle && !minted.dangling,
            "a minted edge derives no flags: {minted:?}"
        );
        let layout = crate::layout::layout(&out);
        assert!(
            layout
                .cards
                .iter()
                .any(|card| card.id == gone && !card.ghost),
            "the card is laid out as a real card: {:#?}",
            layout.cards
        );
    }

    #[test]
    fn no_layout_edge_is_ever_a_self_pair_so_the_self_pin_mark_rule_never_fires() {
        // A connector that pins itself on both ends, plus a removed connector that pins itself
        // and a live decision: the two shapes that could ever produce a (x, x) arrow.
        let a = id('z');
        let b = id('y');
        let looped = id('x');
        let gone = id('w');

        let base_store = Store::new("judge-selfpair-base");
        let from_store = Store::new("judge-selfpair-from");
        let looped_json = connector_json(
            &looped,
            None,
            &pins_json(&[
                pin_json(&looped, &zero_digest()),
                pin_json(&b, &zero_digest()),
            ]),
            &pins_json(&[
                pin_json(&looped, &zero_digest()),
                pin_json(&a, &zero_digest()),
            ]),
        );
        for store in [&base_store, &from_store] {
            store.write_node(&a, &decision_json(&a, "{}", None));
            store.write_node(&b, &decision_json(&b, "{}", None));
            store.write_node(&looped, &looped_json);
        }
        from_store.write_node(
            &gone,
            &record_json(
                &gone,
                "connector",
                "non-contradiction",
                "Removed self-pinner",
                "{}",
                None,
                &pins_json(&[
                    pin_json(&gone, &zero_digest()),
                    pin_json(&a, &zero_digest()),
                ]),
                &pins_json(&[
                    pin_json(&gone, &zero_digest()),
                    pin_json(&b, &zero_digest()),
                ]),
            ),
        );

        let base = load(&base_store);
        let from = from_side(&from_store);
        let out = with_removed(&base, &from);

        for hide in [false, true] {
            let layout =
                crate::layout::layout_visible(&out, &std::collections::BTreeMap::new(), hide);
            for edge in &layout.edges {
                assert_ne!(
                    edge.from, edge.to,
                    "layout must never emit a self pair (hide_connectors = {hide}): {edge:?}"
                );
            }
            for edge in &out.edges {
                assert_ne!(
                    edge.from, edge.to,
                    "the projection must never emit a self pair (hide_connectors = {hide}): {edge:?}"
                );
            }
        }
        assert!(
            !out.edges
                .iter()
                .any(|edge| edge.from == gone && edge.to == gone),
            "with_removed skips self pins: {:#?}",
            out.edges
        );
    }

    // ---------------------------------------------------------------------------------------
    // One revision side as a model: `from_snapshot` agrees with a disk load wherever the
    // projection does not need a working tree to hash or validate files.

    fn vcs_of(store: &Store) -> deccy::vcs::Backend {
        deccy::vcs::detect(store.path(), std::ffi::OsString::new().as_os_str())
    }

    /// The derived finding codes that are work items, not `validate` problems. A revision
    /// has no working tree to validate, so its problem findings stay empty even though the
    /// structural reports (unpinned, dangling, cycles, collisions) are still derived.
    fn derived_codes() -> &'static [&'static str] {
        &["stale", "orphan", "no-rationale"]
    }

    fn derived_findings(model: &Model) -> Vec<(String, Option<String>)> {
        model
            .findings
            .iter()
            .filter(|finding| derived_codes().contains(&finding.code.as_str()))
            .map(|finding| (finding.code.clone(), finding.node.clone()))
            .collect()
    }

    #[test]
    fn from_snapshot_agrees_with_load_on_every_non_disk_fact() {
        let store = Store::new("snapshot-agrees");
        let decision = id('z');
        let orphan = id('y');
        let connector = id('x');
        let ghost_id = id('w');
        store.write_rationale("a.md", "A reason.\n");
        store.write_rationale("c.md", "C reason.\n");
        store.write_claim("alpha.md", "alpha\n");
        let recorded = deccy::canonical::blob_digest(b"alpha\n");
        let claims = format!("{{\"alpha.md\": \"{recorded}\"}}");
        store.write_node(
            &decision,
            &decision_json(&decision, &claims, Some("rationale/a.md")),
        );
        store.write_node(&orphan, &decision_json(&orphan, "{}", None));
        let digest = digest_of(&load(&store), &decision);
        store.write_node(
            &connector,
            &connector_json(
                &connector,
                Some("rationale/c.md"),
                &pins_json(&[
                    pin_json(&ghost_id, &zero_digest()),
                    pin_json(&orphan, &zero_digest()),
                    pin_json(&decision, &digest),
                ]),
                &pins_json(&[pin_json(&decision, "current")]),
            ),
        );

        let disk = load(&store);
        let snapshot = to_side(&store);
        let from_snapshot = Model::from_snapshot(store.path(), &snapshot, disk.vcs.clone());

        assert_eq!(from_snapshot.root, store.path(), "root is the argument");
        assert_eq!(from_snapshot.vcs, disk.vcs, "vcs is the argument");
        assert_eq!(
            from_snapshot.nodes.keys().cloned().collect::<Vec<_>>(),
            disk.nodes.keys().cloned().collect::<Vec<_>>(),
            "the same ids are on both sides"
        );
        for (id, disk_node) in &disk.nodes {
            let node = from_snapshot
                .nodes
                .get(id)
                .unwrap_or_else(|| panic!("snapshot model is missing {id}"));
            assert_eq!(
                (
                    &node.id,
                    &node.short,
                    node.kind,
                    &node.kind_type,
                    &node.title,
                    &node.digest,
                    &node.rationale
                ),
                (
                    &disk_node.id,
                    &disk_node.short,
                    disk_node.kind,
                    &disk_node.kind_type,
                    &disk_node.title,
                    &disk_node.digest,
                    &disk_node.rationale
                ),
                "node {id} must carry the same loaded facts"
            );
            let claims = |rows: &[ClaimRow]| {
                rows.iter()
                    .map(|row| (row.path.clone(), row.at.clone()))
                    .collect::<Vec<_>>()
            };
            // `drift` and `missing` are excluded: they hash files and are compared in the
            // next test, where a revision must leave them empty.
            assert_eq!(
                claims(&node.claims),
                claims(&disk_node.claims),
                "claims of {id} must agree apart from disk-only flags"
            );
            let ends = |rows: &[PinRow]| {
                rows.iter()
                    .map(|row| {
                        (
                            row.target.clone(),
                            row.at.clone(),
                            row.stale.clone(),
                            row.unpinned,
                            row.dangling,
                        )
                    })
                    .collect::<Vec<_>>()
            };
            assert_eq!(
                (ends(&node.head), ends(&node.tail)),
                (ends(&disk_node.head), ends(&disk_node.tail)),
                "pin rows of {id} must agree"
            );
            assert_eq!(
                (
                    node.bad.stale,
                    node.bad.unpinned,
                    node.bad.dangling,
                    node.bad.orphan,
                    node.bad.no_rationale,
                    node.bad.in_cycle
                ),
                (
                    disk_node.bad.stale,
                    disk_node.bad.unpinned,
                    disk_node.bad.dangling,
                    disk_node.bad.orphan,
                    disk_node.bad.no_rationale,
                    disk_node.bad.in_cycle
                ),
                "derived bad flags of {id} must agree"
            );
            let owned = |model: &Model| {
                model
                    .findings
                    .iter()
                    .filter(|finding| finding.node.as_deref() == Some(id.as_str()))
                    .filter(|finding| derived_codes().contains(&finding.code.as_str()))
                    .count()
            };
            assert_eq!(
                owned(&from_snapshot),
                owned(&disk),
                "derived finding count on {id} must agree"
            );
        }
        assert_eq!(from_snapshot.order, disk.order, "left-rail order");
        assert_eq!(from_snapshot.ghosts, disk.ghosts, "dangling pin ghosts");
        assert_eq!(
            from_snapshot.edges, disk.edges,
            "edges and every derived flag must agree"
        );
        assert_eq!(
            derived_findings(&from_snapshot),
            derived_findings(&disk),
            "stale/orphan/no-rationale work items"
        );
        // A revision side has no working tree to validate. It keeps the derived reports
        // above, but must never synthesise a `deccy validate` problem from them: that is
        // the CLI's private problem assembler, and a revision has nothing to validate.
        for finding in &from_snapshot.findings {
            assert_eq!(
                finding.level,
                Level::WorkItem,
                "a revision side must report no problem finding: {:#?}",
                finding_lines(&from_snapshot)
            );
            assert!(
                ![
                    "collision",
                    "dangling",
                    "cycle",
                    "unpinned",
                    "broken",
                    "conflicted",
                    "missing-claim",
                    "missing-rationale",
                ]
                .contains(&finding.code.as_str()),
                "no validation problem may be reported for a revision: {:#?}",
                finding_lines(&from_snapshot)
            );
        }
        assert!(
            from_snapshot
                .findings
                .iter()
                .all(|finding| derived_codes().contains(&finding.code.as_str())),
            "a revision side reports only work-item findings: {:#?}",
            finding_lines(&from_snapshot)
        );
        assert_eq!(
            (
                from_snapshot.counts.nodes,
                from_snapshot.counts.decisions,
                from_snapshot.counts.connectors,
                from_snapshot.counts.stale,
                from_snapshot.counts.unpinned,
                from_snapshot.counts.dangling,
                from_snapshot.counts.cycles,
                from_snapshot.counts.orphans,
                from_snapshot.counts.no_rationale,
                from_snapshot.counts.collisions
            ),
            (
                disk.counts.nodes,
                disk.counts.decisions,
                disk.counts.connectors,
                disk.counts.stale,
                disk.counts.unpinned,
                disk.counts.dangling,
                disk.counts.cycles,
                disk.counts.orphans,
                disk.counts.no_rationale,
                disk.counts.collisions
            ),
            "derived counts must agree, including structural counts that have no problem \
             finding; drift/missing/broken/conflicted are excluded because a revision has no \
             working tree to hash or validate"
        );
    }

    #[test]
    fn from_snapshot_leaves_disk_dependent_reports_empty_and_keeps_root_and_vcs() {
        let store = Store::new("snapshot-disk-reports");
        let claims = BTreeMap::from([
            ("missing.md".to_string(), "a".repeat(64)),
            ("drifting.md".to_string(), "b".repeat(64)),
        ]);
        let record = deccy::record::Record::new(
            claims,
            id('z'),
            deccy::record::Kind::Decision,
            "text",
            Some("rationale/gone.md".to_string()),
            "A revision record".to_string(),
            Vec::new(),
            Vec::new(),
        )
        .expect("valid revision record");
        let mut snapshot = deccy::diff::Snapshot::new();
        snapshot
            .insert(Node {
                record,
                rationale: Some(b"rationale bytes, no disk file\n".to_vec()),
            })
            .expect("insert revision node");

        // Structural facts that a disk load would turn into problems: two owners of one
        // claim, a pin to an unknown id and a pin left at `current`. They stay as derived
        // reports (counts, ghosts, pins), but the revision side must not validate them.
        let second = deccy::record::Record::new(
            BTreeMap::from([("missing.md".to_string(), "a".repeat(64))]),
            id('y'),
            deccy::record::Kind::Decision,
            "text",
            None,
            "Second claim owner".to_string(),
            Vec::new(),
            Vec::new(),
        )
        .expect("valid second owner");
        snapshot
            .insert(Node {
                record: second,
                rationale: None,
            })
            .expect("insert the second claim owner");
        // `Record::new` refuses an unpinned pin, but a revision can contain a hand-written
        // `current` pin: parse the same JSON shape `deccy` accepts from a node file.
        let connector_json: serde_json::Value = serde_json::from_str(&connector_json(
            &id('x'),
            None,
            &pins_json(&[pin_json(&id('w'), &zero_digest())]),
            &pins_json(&[pin_json(&id('z'), "current")]),
        ))
        .expect("valid connector JSON");
        let connector = deccy::record::Record::from_value(&connector_json)
            .expect("valid hand-written connector record");
        snapshot
            .insert(Node {
                record: connector,
                rationale: None,
            })
            .expect("insert revision connector");
        let vcs = vcs_of(&store);

        let model = Model::from_snapshot(store.path(), &snapshot, vcs.clone());

        assert_eq!(model.root, store.path(), "root is kept verbatim");
        assert_eq!(model.vcs, vcs, "vcs is kept verbatim");
        assert_eq!(model.counts.nodes, 3, "every snapshot node gets a card");
        assert_eq!(model.counts.collisions, 1, "the collision is still derived");
        assert_eq!(
            model.counts.dangling, 1,
            "the dangling pin is still derived"
        );
        assert_eq!(
            model.counts.unpinned, 1,
            "the unpinned pin is still derived"
        );
        assert!(
            model.ghosts.contains_key(&id('w')),
            "the ghost is still derived"
        );
        assert!(
            model
                .findings
                .iter()
                .all(|finding| finding.level == Level::WorkItem),
            "a revision side has no working tree to validate: {:#?}",
            finding_lines(&model)
        );
        for code in [
            "drift",
            "missing-claim",
            "missing-rationale",
            "broken",
            "conflicted",
            "collision",
            "dangling",
            "cycle",
            "unpinned",
        ] {
            assert!(
                !model.findings.iter().any(|finding| finding.code == code),
                "a revision must not report {code}: {:#?}",
                finding_lines(&model)
            );
        }
        assert!(
            model
                .findings
                .iter()
                .all(|finding| derived_codes().contains(&finding.code.as_str())),
            "only work-item findings survive: {:#?}",
            finding_lines(&model)
        );
        assert_eq!(
            (
                model.counts.drift,
                model.counts.missing_claims,
                model.counts.missing_rationales,
                model.counts.broken,
                model.counts.conflicted
            ),
            (0, 0, 0, 0, 0),
            "disk-dependent counts are all zero: {:?}",
            model.counts
        );
        let node = &model.nodes[&id('z')];
        assert!(node
            .claims
            .iter()
            .all(|row| row.drift.is_none() && row.missing.is_none()));
        assert!(!node.bad.missing_rationale, "no disk rationale was read");
        assert!(node.findings.iter().all(|index| {
            ![
                "drift",
                "missing-claim",
                "missing-rationale",
                "broken",
                "conflicted",
            ]
            .contains(&model.findings[*index].code.as_str())
        }));
    }

    #[test]
    fn from_snapshot_is_empty_for_an_empty_snapshot_and_matches_a_loaded_ghost() {
        let store = Store::new("snapshot-empty-ghost");
        let empty =
            Model::from_snapshot(store.path(), &deccy::diff::Snapshot::new(), vcs_of(&store));
        assert!(empty.nodes.is_empty() && empty.order.is_empty() && empty.edges.is_empty());
        assert!(empty.ghosts.is_empty() && empty.findings.is_empty());
        assert_eq!(
            empty.counts,
            Counts::default(),
            "an empty snapshot is an empty model"
        );
        assert_eq!(empty.root, store.path());

        let connector = id('z');
        let ghost_id = id('w');
        store.write_node(
            &connector,
            &connector_json(
                &connector,
                None,
                &pins_json(&[pin_json(&ghost_id, &zero_digest())]),
                "[]",
            ),
        );
        let disk = load(&store);
        let snapshot = to_side(&store);
        let model = Model::from_snapshot(store.path(), &snapshot, disk.vcs.clone());
        assert_eq!(
            model.ghosts.get(&ghost_id),
            disk.ghosts.get(&ghost_id),
            "a dangling pin produces the same ghost as Model::load"
        );
        assert!(
            model.ghosts.contains_key(&ghost_id),
            "the fixture must have a ghost: {:#?}",
            model.ghosts
        );
        assert!(
            !model
                .findings
                .iter()
                .any(|finding| finding.code == "dangling"),
            "a dangling pin is a derived ghost, not a validation problem: {:#?}",
            finding_lines(&model)
        );
        assert!(
            model
                .findings
                .iter()
                .all(|finding| finding.level == Level::WorkItem),
            "an empty revision side has no problem findings: {:#?}",
            finding_lines(&model)
        );
    }

    #[test]
    fn load_is_load_detect_project_and_project_matches_load_on_every_category() {
        let production = fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/model.rs"),
        )
        .expect("read src/model.rs");
        let load_body = &production[production.find("pub fn load(").expect("Model::load")..];
        let load_body = &load_body[..load_body.find("\n    }").expect("end of Model::load")];
        for needle in ["Graph::load(", "deccy::vcs::detect(", "project("] {
            assert!(
                load_body.contains(needle),
                "Model::load must be Graph::load + detect + project ({needle}): {load_body:?}"
            );
        }

        let store = Store::new("project-every-category");
        let stale_target = id('z');
        let unpinned_target = id('y');
        let connector = id('x');
        let other_connector = id('w');
        let orphan = id('v');
        let ghost_id = id('u');
        store.write_rationale("a.md", "A reason.\n");
        store.write_rationale("b.md", "B reason.\n");
        store.write_rationale("c.md", "C reason.\n");
        store.write_rationale("d.md", "D reason.\n");
        store.write_claim("alpha.md", "alpha\n");
        store.write_claim("shared.md", "shared\n");
        let alpha = deccy::canonical::blob_digest(b"alpha\n");
        let shared = deccy::canonical::blob_digest(b"shared\n");
        let claims = format!(
            "{{\"alpha.md\": \"{alpha}\", \"missing.md\": \"{alpha}\", \"shared.md\": \"{shared}\"}}"
        );
        store.write_node(
            &stale_target,
            &decision_json(&stale_target, &claims, Some("rationale/a.md")),
        );
        store.write_node(
            &unpinned_target,
            &decision_json(&unpinned_target, "{}", Some("rationale/b.md")),
        );
        // A second owner of `shared.md` is the collision.
        store.write_node(
            &orphan,
            &decision_json(&orphan, &format!("{{\"shared.md\": \"{shared}\"}}"), None),
        );
        let digest = digest_of(&load(&store), &stale_target);
        store.write_node(
            &connector,
            &connector_json(
                &connector,
                Some("rationale/c.md"),
                &pins_json(&[
                    pin_json(&ghost_id, &zero_digest()),
                    pin_json(&unpinned_target, "current"),
                    pin_json(&stale_target, &zero_digest()),
                ]),
                &pins_json(&[pin_json(&other_connector, &zero_digest())]),
            ),
        );
        store.write_node(
            &other_connector,
            &connector_json(
                &other_connector,
                Some("rationale/d.md"),
                &pins_json(&[pin_json(&connector, &zero_digest())]),
                "[]",
            ),
        );
        store.write_claim("alpha.md", "alpha\nedited\n");

        let disk = load(&store);
        let graph = deccy::graph::Graph::load(store.path()).expect("graph loads");
        let projected = Model::project(store.path().to_path_buf(), graph, disk.vcs.clone());
        assert_eq!(
            projected, disk,
            "project must be exactly the old load projection, including its work items"
        );
        assert!(
            disk.findings.iter().any(|finding| finding.code == "stale")
                && disk
                    .findings
                    .iter()
                    .any(|finding| finding.code == "unpinned")
                && disk
                    .findings
                    .iter()
                    .any(|finding| finding.code == "dangling")
                && disk.findings.iter().any(|finding| finding.code == "cycle")
                && disk.findings.iter().any(|finding| finding.code == "orphan")
                && disk
                    .findings
                    .iter()
                    .any(|finding| finding.code == "no-rationale")
                && disk.findings.iter().any(|finding| finding.code == "drift")
                && disk
                    .findings
                    .iter()
                    .any(|finding| finding.code == "collision")
                && disk
                    .findings
                    .iter()
                    .any(|finding| finding.code == "missing-claim"),
            // Model findings are the view's spelling: hyphens, like the `status` keys.
            // deccy calls the same `validate` problem `missing_claim`; `project` normalises
            // that code once at the join, so the fixture pins the hyphenated code here.
            "the fixture must cover every category: {:#?}",
            finding_lines(&disk)
        );
    }

    #[test]
    fn with_removed_over_a_snapshot_base_adds_removed_cards_edges_and_is_idempotent() {
        let kept = id('z');
        let gone_decision = id('y');
        let gone_connector = id('x');
        let to_store = Store::new("snapshot-removed-to");
        let from_store = Store::new("snapshot-removed-from");
        to_store.write_node(&kept, &decision_json(&kept, "{}", None));
        from_store.write_node(&kept, &decision_json(&kept, "{}", None));
        from_store.write_node(&gone_decision, &decision_json(&gone_decision, "{}", None));
        from_store.write_node(
            &gone_connector,
            &connector_json(
                &gone_connector,
                None,
                &pins_json(&[pin_json(&kept, &zero_digest())]),
                &pins_json(&[pin_json(&gone_decision, "current")]),
            ),
        );

        let to = to_side(&to_store);
        let from = from_side(&from_store);
        let base = Model::from_snapshot(to_store.path(), &to, vcs_of(&to_store));
        let out = with_removed(&base, &from);

        assert!(
            out.nodes.contains_key(&kept),
            "ids on the to side stay: {:?}",
            out.nodes.keys().collect::<Vec<_>>()
        );
        for id in [&gone_decision, &gone_connector] {
            assert!(
                out.nodes.contains_key(id),
                "from-only ids become removed cards: {:?}",
                out.nodes.keys().collect::<Vec<_>>()
            );
        }
        let edge = |from_id: &str, to_id: &str| {
            out.edges
                .iter()
                .find(|edge| edge.from == from_id && edge.to == to_id)
                .cloned()
                .unwrap_or_else(|| panic!("missing edge {from_id} -> {to_id}: {:#?}", out.edges))
        };
        assert_eq!(edge(&gone_connector, &kept).ends, vec![End::Head]);
        assert_eq!(edge(&gone_decision, &gone_connector).ends, vec![End::Tail]);
        assert_eq!(
            with_removed(&out, &from),
            out,
            "applying removed cards twice changes nothing"
        );
    }

    /// A revision may have claimed files that the working tree would refuse or report as
    /// missing (`..`, absolute paths). `from_snapshot` must derive the owners from the record
    /// alone and never hash, open or validate any file.
    #[test]
    fn from_snapshot_derives_hostile_claim_paths_without_any_disk_report() {
        let store = Store::new("snapshot-hostile-claims");
        let owner = id('z');
        let other = id('y');
        let outside = "../outside.md";
        let absolute = "/etc/passwd";
        let hash = "a".repeat(64);
        let record = deccy::record::Record::new(
            BTreeMap::from([
                (outside.to_string(), hash.clone()),
                (absolute.to_string(), "b".repeat(64)),
            ]),
            owner.clone(),
            deccy::record::Kind::Decision,
            "text",
            None,
            "Claims outside the store".to_string(),
            Vec::new(),
            Vec::new(),
        )
        .expect("claim keys with .. and an absolute path are legal records");
        let other_record = deccy::record::Record::new(
            BTreeMap::from([(outside.to_string(), hash.clone())]),
            other.clone(),
            deccy::record::Kind::Decision,
            "text",
            None,
            "Second owner".to_string(),
            Vec::new(),
            Vec::new(),
        )
        .expect("the second owner is a legal record");
        let mut snapshot = deccy::diff::Snapshot::new();
        snapshot
            .insert(Node {
                record,
                rationale: None,
            })
            .expect("insert the first owner");
        snapshot
            .insert(Node {
                record: other_record,
                rationale: None,
            })
            .expect("insert the second owner");
        let vcs = vcs_of(&store);

        let model = Model::from_snapshot(store.path(), &snapshot, vcs.clone());

        assert_eq!(model.root, store.path(), "root is kept verbatim");
        assert_eq!(model.vcs, vcs, "vcs is kept verbatim");
        assert_eq!(model.counts.nodes, 2, "both owners are cards");
        assert_eq!(
            model.counts.collisions, 1,
            "the shared claim still collides"
        );
        assert_eq!(model.counts.missing_claims, 0, "no file is checked");
        assert_eq!(model.counts.missing_rationales, 0, "no pointer is checked");
        assert_eq!(model.counts.drift, 0, "no claim is re-hashed");
        assert_eq!(
            model.counts.no_rationale, 2,
            "null pointers are still derived"
        );
        for id in [&owner, &other] {
            let claim = model.nodes[id]
                .claims
                .iter()
                .find(|claim| claim.path == outside)
                .unwrap_or_else(|| panic!("the hostile claim survived: {:#?}", model.nodes[id]));
            assert_eq!(claim.at, hash);
            assert!(claim.drift.is_none() && claim.missing.is_none());
        }
        assert!(
            model.findings.iter().all(|finding| {
                finding.level == Level::WorkItem && derived_codes().contains(&finding.code.as_str())
            }),
            "no disk validation finding may appear: {:#?}",
            finding_lines(&model)
        );
        for code in [
            "collision",
            "missing-claim",
            "missing-rationale",
            "drift",
            "dangling",
            "cycle",
            "unpinned",
        ] {
            assert!(
                !model.findings.iter().any(|finding| finding.code == code),
                "{code} is a validation problem: {:#?}",
                finding_lines(&model)
            );
        }
    }

    /// Prefix-colliding ids and hundreds of nodes are a projection stress case: abbreviations
    /// are shortest-unique against nodes and ghosts, and no duplicate card or order entry may
    /// appear when a revision is big.
    #[test]
    fn from_snapshot_keeps_unique_abbreviations_for_prefix_collisions_and_hundreds_of_nodes() {
        let store = Store::new("snapshot-many-ids");
        let alphabet = b"zyxwvutsrqponmlk";
        let mut ids: Vec<String> = (0..300u32)
            .map(|number| {
                let mut text = "k".repeat(28);
                for shift in [12, 8, 4, 0] {
                    text.push(alphabet[((number >> shift) & 15) as usize] as char);
                }
                text
            })
            .collect();
        // Shares 31 characters with the first id but is a different node.
        let mut collision = ids[0].clone();
        collision.replace_range(0..1, "z");
        ids.push(collision);
        let mut snapshot = deccy::diff::Snapshot::new();
        for id in &ids {
            let record = deccy::record::Record::new(
                BTreeMap::new(),
                id.clone(),
                deccy::record::Kind::Decision,
                "text",
                None,
                "Many".to_string(),
                Vec::new(),
                Vec::new(),
            )
            .unwrap_or_else(|error| panic!("valid record for {id}: {error}"));
            snapshot
                .insert(Node {
                    record,
                    rationale: None,
                })
                .unwrap_or_else(|error| panic!("insert {id}: {error}"));
        }

        let model = Model::from_snapshot(store.path(), &snapshot, vcs_of(&store));

        assert_eq!(model.counts.nodes, ids.len(), "every id gets a card");
        assert_eq!(model.order.len(), ids.len(), "order has no duplicates");
        let abbreviations: std::collections::BTreeSet<&str> = model
            .nodes
            .values()
            .map(|node| node.short.as_str())
            .collect();
        assert_eq!(
            abbreviations.len(),
            ids.len(),
            "short ids must be unique against nodes and ghosts"
        );
        let mut sorted = ids.clone();
        sorted.sort();
        assert_eq!(model.order, sorted, "order is the sorted snapshot id list");
        assert_eq!(
            model.nodes[&ids[0]].short.len(),
            32,
            "a prefix collision forces the full id"
        );
        assert!(
            model
                .findings
                .iter()
                .all(|finding| finding.level == Level::WorkItem),
            "no work item may become a validation problem: {:#?}",
            finding_lines(&model)
        );
    }
}
