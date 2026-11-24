//! Contracts for the view-facing projection of one `deccy` graph.
//!
//! This module deliberately contains no gpui types: `Model::load` reads a store once and joins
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
fn problem_node(problem: &deccy::graph::Problem, nodes: &BTreeMap<String, VisNode>) -> Option<String> {
    let named = problem
        .message
        .strip_prefix("node ")
        .or_else(|| problem.message.strip_prefix("connector "))
        .and_then(|rest| rest.split_whitespace().next())?;
    nodes.contains_key(named).then(|| named.to_string())
}

impl Model {
    pub fn load(root: impl AsRef<Path>) -> Result<Model, LoadError> {
        let root = root.as_ref().to_path_buf();
        let graph = deccy::graph::Graph::load(&root).map_err(LoadError::Refusal)?;
        let path = std::env::var_os("PATH").unwrap_or_else(OsString::new);
        let vcs = deccy::vcs::detect(&root, path.as_os_str());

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
                *stale_by_connector.entry(entry.connector.clone()).or_default() += 1;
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
            missing_claim_index.insert(
                (entry.id.clone(), entry.path.clone()),
                entry.reason.clone(),
            );
            *missing_claim_by_node
                .entry(entry.id.clone())
                .or_default() += 1;
        }
        let missing_rationale: BTreeSet<&str> = graph
            .missing_rationales
            .iter()
            .map(|entry| entry.id.as_str())
            .collect();
        let orphans: BTreeSet<&str> = graph.orphans.iter().map(String::as_str).collect();
        let no_rationale: BTreeSet<&str> = graph.no_rationale.iter().map(String::as_str).collect();
        let broken: BTreeSet<&str> = graph.broken.iter().map(|entry| entry.name.as_str()).collect();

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
                    let pkey = (
                        connector.clone(),
                        end_name.to_string(),
                        pin.id.clone(),
                    );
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
            push(&problem.code, line, Level::Problem, node);
        }
        for entry in &graph.stale {
            let lines = entry.lines();
            for (index, pin) in entry.pins.iter().enumerate() {
                let line = lines
                    .get(index + 1)
                    .cloned()
                    .unwrap_or_else(|| format!("{} {} expects {} has {}", pin.end, pin.id, pin.expects, pin.has));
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

        Ok(Model {
            root,
            vcs,
            nodes,
            order,
            edges,
            ghosts,
            findings,
            counts,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    static NEXT_STORE: AtomicUsize = AtomicUsize::new(0);

    /// deccy ids are 32 reverse-hex characters (`k..z`), not 0-9a-f.
    fn id(letter: char) -> String {
        letter.to_string().repeat(32)
    }

    fn zero_digest() -> String {
        "0".repeat(64)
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
        record_json(id, "decision", "text", "A decision", claims, rationale, "[]", "[]")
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
        assert_eq!(edge.to, decision, "a head pin enters the concluded decision");
        assert_eq!(edge.ends, vec![End::Head], "ends: {:?}", edge.ends);

        assert_eq!(model.nodes.len(), 2, "nodes: {:?}", model.nodes.keys());
        assert_eq!(model.order.len(), model.nodes.len(), "order: {:?}", model.order);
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
        store.write_node(&connector, &connector_json(&connector, Some("rationale/b.md"), "[]", "[]"));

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
        assert_eq!(actual, &digest_of(&model, &decision), "stale actual digest: {row:?}");
        assert!(!row.unpinned && !row.dangling, "stale-only pin row: {row:?}");

        assert!(model.edges[0].stale, "edge should be stale: {:#?}", model.edges);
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
        assert!(row.stale.is_none(), "current pin must not also be stale: {row:?}");
        assert!(!row.dangling, "current pin to an existing node is not dangling: {row:?}");
        assert!(model.edges[0].unpinned, "edge should be unpinned: {:#?}", model.edges);
        assert!(!model.edges[0].stale, "edge must not be stale: {:#?}", model.edges);

        let lines = finding_lines(&model);
        assert!(
            model.findings.iter().any(|finding| {
                finding.code == "unpinned" && finding.node.as_deref() == Some(connector.as_str())
            }),
            "expected an unpinned finding on {connector}, got: {lines:#?}"
        );
        assert!(
            !model.findings.iter().any(|finding| finding.code == "stale"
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
        assert!(row.dangling, "pin to a missing id should be dangling: {row:?}");
        assert!(row.stale.is_none(), "missing target cannot be stale: {row:?}");
        assert!(model.edges[0].dangling, "edge should be dangling: {:#?}", model.edges);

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
            .unwrap_or_else(|| panic!("missing tail edge {decision} -> {connector}: {:#?}", model.edges));
        assert_eq!(tail.ends, vec![End::Tail], "tail edge ends: {:?}", tail.ends);
        let head = model
            .edges
            .iter()
            .find(|edge| edge.from == connector && edge.to == decision)
            .unwrap_or_else(|| panic!("missing head edge {connector} -> {decision}: {:#?}", model.edges));
        assert_eq!(head.ends, vec![End::Head], "head edge ends: {:?}", head.ends);
        assert_eq!(model.nodes[&connector].head.len(), 1, "head rows: {:#?}", model.nodes[&connector]);
        assert_eq!(model.nodes[&connector].tail.len(), 1, "tail rows: {:#?}", model.nodes[&connector]);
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
        assert_eq!(before.counts.drift, 0, "counts before edit: {:?}", before.counts);
        store.write_claim("alpha.md", "alpha\nedited\n");

        let model = load(&store);
        let row = model.nodes[&decision]
            .claims
            .first()
            .unwrap_or_else(|| panic!("decision has no claim row: {:#?}", model.nodes));
        assert_eq!(row.path, "alpha.md", "claim row: {row:?}");
        assert_eq!(row.at, recorded, "claim row should keep the recorded digest: {row:?}");
        assert!(row.drift.is_some(), "edited claim should have a drift digest: {row:?}");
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
        assert!(!model.findings.is_empty(), "fixture should produce findings");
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
        assert_ne!(digest, zero_digest(), "fixture needs a nonzero target digest");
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
        assert_eq!(model, load(&store), "findings/edges/order/ghosts must be deterministic");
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
        assert!(edge.cycle, "the edge for both cycle steps must be marked: {edge:?}");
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
            .unwrap_or_else(|| panic!("missing premise edge {premise} -> {connector}: {:#?}", model.edges));
        assert_eq!(tail.ends, vec![End::Tail], "premise edge ends: {:?}", tail.ends);
        let head = model
            .edges
            .iter()
            .find(|edge| edge.from == connector && edge.to == conclusion)
            .unwrap_or_else(|| panic!("missing conclusion edge {connector} -> {conclusion}: {:#?}", model.edges));
        assert_eq!(head.ends, vec![End::Head], "conclusion edge ends: {:?}", head.ends);
        assert!(
            !model.edges.iter().any(|edge| edge.from == conclusion && edge.to == connector),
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
        assert_eq!(rank_of(&c), rank_of(&d), "sibling conclusions share a layer");
        for (from, to) in [(&a, &x), (&x, &b), (&b, &y), (&y, &c), (&y, &d)] {
            assert!(
                result.edges.iter().any(|edge| edge.from == *from && edge.to == *to),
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
        assert_eq!(edge.from, connector, "a head pin leaves the connector: {edge:?}");
        assert_eq!(edge.to, ghost_id, "a head pin points at the ghost: {edge:?}");
        assert_eq!(edge.ends, vec![End::Head], "head edge ends: {:?}", edge.ends);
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
            assert!(edge.cycle, "head-only cycle step {from} -> {to} unmarked: {edge:?}");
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
            &connector_json(
                &x,
                None,
                "[]",
                &pins_json(&[pin_json(&y, &zero_digest())]),
            ),
        );
        store.write_node(
            &y,
            &connector_json(
                &y,
                None,
                "[]",
                &pins_json(&[pin_json(&x, &zero_digest())]),
            ),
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
            assert!(edge.cycle, "tail-only cycle step {from} -> {to} unmarked: {edge:?}");
        }
        assert!(model.nodes[&x].bad.in_cycle && model.nodes[&y].bad.in_cycle);
        assert_eq!(model.counts.cycles, 1, "counts: {:?}", model.counts);
    }
}
