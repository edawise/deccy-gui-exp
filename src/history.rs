//! The pure history/version domain core: revision DAG walks, per-branch cursors,
//! precomputed change layers and the version state they compose into.
//!
//! Everything here is plain Rust over `std` collections. Nothing touches the UI toolkit, the
//! filesystem or a VCS process, so the graph UI can compute a history view (and the
//! diff behind it) from already-read data, and the same logic is testable headless.
//!
//! The model has four layers:
//!
//! - [`HistoryDag`] describes revisions and their parents (first parent first), and
//!   walks first-parent or explicitly chosen ancestry paths plus ranges.
//! - [`HistorySelection`] holds one [`BranchCursor`] per selected branch. The primary
//!   branch supplies the topology head; secondary branches keep their own focus.
//! - A [`ChangeLayer`] is one precomputed `parent -> child` change: node facts,
//!   content versions and provenance. [`VersionState`] composes layers by node id,
//!   keeping every distinct content version in encounter order and tombstoning
//!   removals, so a merge's repeated changes never double count.
//! - [`HistoryCache`] is the progressive answer cache: requests supersede older
//!   answers, provisional coverage upgrades to final, finals are immutable by
//!   revision identity, and working-tree content is scoped to a generation key.
//!
//! [`reveal_for_changes`] is the one presentation helper: it computes temporary
//! ancestor paths for changed revisions without mutating the user's expansion state.

#![allow(dead_code)] // Pure core stage: the graph UI adopts these APIs in a later stage.

use std::collections::{BTreeMap, BTreeSet};
use std::hash::{Hash, Hasher};

// ---------------------------------------------------------------------------
// Revisions and timelines
// ---------------------------------------------------------------------------

/// One side of a history comparison: a commit id, or the working tree pseudo
/// revision that always sits after the checked-out head.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum RevisionId {
    Commit(String),
    WorkingTree,
}

impl RevisionId {
    /// A revision naming `id`.
    pub fn commit(id: &str) -> Self {
        RevisionId::Commit(id.to_string())
    }

    /// Whether this is the working-tree pseudo revision rather than a commit.
    pub fn is_working_tree(&self) -> bool {
        matches!(self, RevisionId::WorkingTree)
    }
}

/// A described revision DAG. Each revision maps to its parents, first parent
/// first, exactly as a VCS prints them.
#[derive(Clone, Debug, Default)]
pub struct HistoryDag {
    parents: BTreeMap<String, Vec<String>>,
}

impl HistoryDag {
    /// An empty DAG.
    pub fn new() -> Self {
        Self::default()
    }

    /// Describe `id` with `parents`. Re-inserting a revision replaces its parents.
    pub fn insert(&mut self, id: &str, parents: &[&str]) {
        self.parents.insert(
            id.to_string(),
            parents.iter().map(|parent| parent.to_string()).collect(),
        );
    }

    /// A content fingerprint of the described revision graph. Callers that
    /// cache DAG-dependent derivations key on this value instead of an object
    /// address, so a DAG mutated in place at the same address still invalidates.
    pub fn fingerprint(&self) -> u64 {
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        self.parents.len().hash(&mut hasher);
        for (id, parents) in &self.parents {
            id.hash(&mut hasher);
            parents.hash(&mut hasher);
        }
        hasher.finish()
    }

    /// The parents of `id`, first parent first, or `None` when it is not described.
    pub fn parents(&self, id: &str) -> Option<&[String]> {
        self.parents.get(id).map(Vec::as_slice)
    }

    /// Whether `id` is part of this DAG.
    pub fn contains(&self, id: &str) -> bool {
        self.parents.contains_key(id)
    }

    /// `head` first, then its first parent repeatedly down to a root.
    ///
    /// A non-first parent is never given an invented linear position, so a merged
    /// side branch simply does not appear. An undescribed head walks nothing.
    pub fn first_parent_path(&self, head: &str) -> Vec<String> {
        self.walk(head, &BTreeMap::new())
    }

    /// Like [`Self::first_parent_path`], but a revision listed in `choices` follows
    /// that parent index instead of the first parent. A choice outside the parent
    /// list falls back to the first parent, so a stale choice is harmless.
    pub fn ancestry_path(&self, head: &str, choices: &BTreeMap<String, usize>) -> Vec<String> {
        self.walk(head, choices)
    }

    /// The shared walk behind both paths: follow `choices` (default first parent)
    /// until a root, an undescribed revision, or a cycle would repeat one.
    fn walk(&self, head: &str, choices: &BTreeMap<String, usize>) -> Vec<String> {
        if !self.parents.contains_key(head) {
            return Vec::new();
        }
        let mut path = Vec::new();
        let mut seen = BTreeSet::new();
        let mut current = head.to_string();
        while seen.insert(current.clone()) {
            path.push(current.clone());
            let Some(parents) = self.parents.get(&current) else {
                break;
            };
            if parents.is_empty() {
                break;
            }
            let index = choices.get(&current).copied().unwrap_or(0);
            let parent = parents.get(index).unwrap_or(&parents[0]);
            if !self.parents.contains_key(parent) {
                break;
            }
            current = parent.clone();
        }
        path
    }

    /// Whether `ancestor` lies on some parent path of `descendant` (excluding
    /// the trivial case where they are the same revision).
    fn is_ancestor(&self, ancestor: &str, descendant: &str) -> bool {
        ancestor != descendant && self.reachable(descendant).contains(ancestor)
    }

    /// Every revision reachable from `start`, including `start` itself.
    fn reachable(&self, start: &str) -> BTreeSet<String> {
        let mut seen = BTreeSet::new();
        let mut pending = vec![start.to_string()];
        while let Some(id) = pending.pop() {
            if !seen.insert(id.clone()) {
                continue;
            }
            if let Some(parents) = self.parents.get(&id) {
                for parent in parents {
                    if !seen.contains(parent) {
                        pending.push(parent.clone());
                    }
                }
            }
        }
        seen
    }

    /// Revisions reachable from `tip`, minus `base` and everything reachable from
    /// it, parents before children and ties broken by id.
    ///
    /// This is the edge range `(base, tip]`: the base state is the starting point
    /// and is not itself reported. An undescribed tip has no range.
    pub fn range_revisions(&self, base: &str, tip: &str) -> Vec<String> {
        if !self.parents.contains_key(tip) {
            return Vec::new();
        }
        let tip_reachable = self.reachable(tip);
        let base_reachable = self.reachable(base);
        let included: BTreeSet<String> =
            tip_reachable.difference(&base_reachable).cloned().collect();
        if included.is_empty() {
            return Vec::new();
        }

        // Kahn's algorithm over the included edges, with a sorted ready set so
        // independent revisions come out by id.
        let mut indegree: BTreeMap<String, usize> =
            included.iter().map(|id| (id.clone(), 0)).collect();
        let mut children: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for id in &included {
            if let Some(parents) = self.parents.get(id) {
                for parent in parents {
                    if included.contains(parent) {
                        *indegree.get_mut(id).expect("included revision") += 1;
                        children.entry(parent.clone()).or_default().push(id.clone());
                    }
                }
            }
        }
        let mut ready: BTreeSet<String> = indegree
            .iter()
            .filter(|(_, degree)| **degree == 0)
            .map(|(id, _)| id.clone())
            .collect();
        let mut ordered = Vec::with_capacity(included.len());
        let mut remaining = included;
        while let Some(id) = ready.iter().next().cloned() {
            ready.remove(&id);
            remaining.remove(&id);
            ordered.push(id.clone());
            if let Some(children) = children.get(&id) {
                for child in children {
                    if let Some(degree) = indegree.get_mut(child) {
                        *degree -= 1;
                        if *degree == 0 {
                            ready.insert(child.clone());
                        }
                    }
                }
            }
        }
        // Only a cycle (invalid DAG input) leaves revisions unprocessed; report
        // them by id rather than silently dropping them.
        ordered.extend(remaining);
        ordered
    }
}

// ---------------------------------------------------------------------------
// Cursors per selected branch
// ---------------------------------------------------------------------------

/// Where one selected branch is looking: its head, its focus revision and an
/// optional anchor forming a range.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BranchCursor {
    branch: String,
    head: String,
    focus: RevisionId,
    anchor: Option<RevisionId>,
}

impl BranchCursor {
    /// A cursor on `branch` whose focus is the working tree, with no anchor.
    pub fn at_working_tree(branch: &str, head: &str) -> Self {
        BranchCursor {
            branch: branch.to_string(),
            head: head.to_string(),
            focus: RevisionId::WorkingTree,
            anchor: None,
        }
    }

    /// The branch this cursor belongs to.
    pub fn branch(&self) -> &str {
        &self.branch
    }

    /// The branch head the cursor was created for.
    pub fn head(&self) -> &str {
        &self.head
    }

    /// The revision currently focused.
    pub fn focus(&self) -> &RevisionId {
        &self.focus
    }

    /// The optional range anchor.
    pub fn anchor(&self) -> Option<&RevisionId> {
        self.anchor.as_ref()
    }

    /// Whether the focus is the working-tree pseudo revision.
    pub fn is_working_tree(&self) -> bool {
        self.focus.is_working_tree()
    }

    /// Focus a commit revision.
    pub fn focus_commit(&mut self, id: &str) {
        self.focus = RevisionId::commit(id);
    }

    /// Focus the working-tree pseudo revision.
    pub fn focus_working_tree(&mut self) {
        self.focus = RevisionId::WorkingTree;
    }

    /// Set the range anchor.
    pub fn set_anchor(&mut self, id: RevisionId) {
        self.anchor = Some(id);
    }

    /// Clear the range anchor.
    pub fn clear_anchor(&mut self) {
        self.anchor = None;
    }

    /// The `(anchor, focus)` range when an anchor is set.
    pub fn range(&self) -> Option<(RevisionId, RevisionId)> {
        self.anchor
            .clone()
            .map(|anchor| (anchor, self.focus.clone()))
    }
}

/// The selected branches and their cursors. The first selected branch is primary
/// and supplies the topology head; every other selected branch is secondary and
/// keeps its own independent focus.
#[derive(Clone, Debug, Default)]
pub struct HistorySelection {
    cursors: BTreeMap<String, BranchCursor>,
    primary: Option<String>,
}

impl HistorySelection {
    /// An empty selection.
    pub fn new() -> Self {
        Self::default()
    }

    /// Select `branch` at its head, focusing the working tree. Returns `false`
    /// when the branch was already selected (its cursor is left untouched).
    pub fn select(&mut self, branch: &str, head: &str) -> bool {
        if self.cursors.contains_key(branch) {
            return false;
        }
        self.cursors.insert(
            branch.to_string(),
            BranchCursor::at_working_tree(branch, head),
        );
        if self.primary.is_none() {
            self.primary = Some(branch.to_string());
        }
        true
    }

    /// Deselect `branch`. When it was primary, the next selected branch in
    /// sorted order is promoted. Returns whether anything was removed.
    pub fn deselect(&mut self, branch: &str) -> bool {
        let removed = self.cursors.remove(branch).is_some();
        if removed && self.primary.as_deref() == Some(branch) {
            self.primary = self.cursors.keys().next().cloned();
        }
        removed
    }

    /// Whether `branch` is selected.
    pub fn is_selected(&self, branch: &str) -> bool {
        self.cursors.contains_key(branch)
    }

    /// Make an already selected `branch` primary. Returns `false` when it is not
    /// selected.
    pub fn set_primary(&mut self, branch: &str) -> bool {
        if !self.cursors.contains_key(branch) {
            return false;
        }
        self.primary = Some(branch.to_string());
        true
    }

    /// The primary branch, if any.
    pub fn primary(&self) -> Option<&str> {
        self.primary.as_deref()
    }

    /// The cursor of `branch`.
    pub fn cursor(&self, branch: &str) -> Option<&BranchCursor> {
        self.cursors.get(branch)
    }

    /// The cursor of `branch`, mutably.
    pub fn cursor_mut(&mut self, branch: &str) -> Option<&mut BranchCursor> {
        self.cursors.get_mut(branch)
    }

    /// The primary branch's head: the revision the graph is laid out from.
    pub fn topology_head(&self) -> Option<&str> {
        self.primary
            .as_ref()
            .and_then(|branch| self.cursors.get(branch))
            .map(BranchCursor::head)
    }

    /// Every selected branch except the primary, sorted by name.
    pub fn secondary(&self) -> Vec<&str> {
        self.cursors
            .keys()
            .filter(|branch| Some(branch.as_str()) != self.primary.as_deref())
            .map(String::as_str)
            .collect()
    }

    /// The focus of `branch`'s cursor.
    pub fn focus(&self, branch: &str) -> Option<&RevisionId> {
        self.cursor(branch).map(BranchCursor::focus)
    }
}

// ---------------------------------------------------------------------------
// Change layers and composed version state
// ---------------------------------------------------------------------------

/// What happened to a node between two revisions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChangeKind {
    Added,
    Removed,
    Changed,
}

/// One directed history edge: from `parent` to `child`.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct EdgeKey {
    parent: RevisionId,
    child: RevisionId,
}

impl EdgeKey {
    /// The edge `parent -> child`.
    pub fn new(parent: RevisionId, child: RevisionId) -> Self {
        EdgeKey { parent, child }
    }

    /// The parent side.
    pub fn parent(&self) -> &RevisionId {
        &self.parent
    }

    /// The child side.
    pub fn child(&self) -> &RevisionId {
        &self.child
    }
}

/// One node's content at a revision: its stable node id, content digest,
/// display path, and the revision that introduced this version.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NodeVersion {
    pub node: String,
    pub digest: String,
    pub path: String,
    pub origin: RevisionId,
}

impl NodeVersion {
    /// A version of `node` with `digest` at `path`, introduced by `origin`.
    pub fn new(node: &str, digest: &str, path: &str, origin: RevisionId) -> Self {
        NodeVersion {
            node: node.to_string(),
            digest: digest.to_string(),
            path: path.to_string(),
            origin,
        }
    }
}

/// One node's fact inside a layer, with the version it carries when it still
/// exists after the change.
#[derive(Clone, Debug, PartialEq, Eq)]
struct LayerRecord {
    kind: ChangeKind,
    path: String,
    version: Option<NodeVersion>,
}

/// One precomputed `parent -> child` change, attributed to the revision that
/// produced it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChangeLayer {
    edge: EdgeKey,
    origin: RevisionId,
    records: BTreeMap<String, LayerRecord>,
}

impl ChangeLayer {
    /// An empty layer for `edge`, attributed to `origin`.
    pub fn new(edge: EdgeKey, origin: RevisionId) -> Self {
        ChangeLayer {
            edge,
            origin,
            records: BTreeMap::new(),
        }
    }

    /// Record what happened to `node`, replacing any earlier record for it in
    /// this layer. A removal tombstones the node and carries no version.
    pub fn record(&mut self, node: &str, kind: ChangeKind, digest: &str, path: &str) -> &mut Self {
        let version = (kind != ChangeKind::Removed)
            .then(|| NodeVersion::new(node, digest, path, self.origin.clone()));
        self.records.insert(
            node.to_string(),
            LayerRecord {
                kind,
                path: path.to_string(),
                version,
            },
        );
        self
    }

    /// The edge this layer describes.
    pub fn edge(&self) -> &EdgeKey {
        &self.edge
    }

    /// The revision that produced this layer.
    pub fn origin(&self) -> &RevisionId {
        &self.origin
    }

    /// The fact recorded for `node`, if any.
    pub fn fact(&self, node: &str) -> Option<ChangeKind> {
        self.records.get(node).map(|record| record.kind)
    }

    /// The surviving version recorded for `node`: `None` for an untouched node
    /// and for a removal.
    pub fn version(&self, node: &str) -> Option<&NodeVersion> {
        self.records
            .get(node)
            .and_then(|record| record.version.as_ref())
    }

    /// The surviving versions in this layer, by node id.
    pub fn versions(&self) -> impl Iterator<Item = &NodeVersion> {
        self.records
            .values()
            .filter_map(|record| record.version.as_ref())
    }

    /// Every affected node mapped to its display path, removals included.
    pub fn affected(&self) -> BTreeMap<String, String> {
        self.records
            .iter()
            .map(|(node, record)| (node.clone(), record.path.clone()))
            .collect()
    }

    /// The origin change mapped to every node it affected, removals included.
    pub fn provenance(&self) -> BTreeMap<RevisionId, BTreeSet<String>> {
        let mut provenance = BTreeMap::new();
        if !self.records.is_empty() {
            provenance.insert(
                self.origin.clone(),
                self.records.keys().cloned().collect::<BTreeSet<String>>(),
            );
        }
        provenance
    }
}

/// Counts over a version state: present node ids, distinct content versions
/// across their stacks, and tombstoned node ids.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VersionSummary {
    pub nodes: usize,
    pub versions: usize,
    pub removed: usize,
}

/// Every distinct content version seen for one node, in encounter order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VersionStack {
    node: String,
    versions: Vec<NodeVersion>,
    /// Index of the version that is currently newest. A reverted digest reuses
    /// its existing entry, so this can point before the end of the stack.
    current: Option<usize>,
}

impl VersionStack {
    fn new(node: &str) -> Self {
        VersionStack {
            node: node.to_string(),
            versions: Vec::new(),
            current: None,
        }
    }

    /// The node id.
    pub fn node(&self) -> &str {
        &self.node
    }

    /// The number of distinct content digests.
    pub fn len(&self) -> usize {
        self.versions.len()
    }

    /// Whether there is no version (only possible for an empty stack).
    pub fn is_empty(&self) -> bool {
        self.versions.is_empty()
    }

    /// The distinct content digests, in encounter order.
    pub fn digests(&self) -> Vec<&str> {
        self.versions
            .iter()
            .map(|version| version.digest.as_str())
            .collect()
    }

    /// The versions themselves, oldest first.
    pub fn versions(&self) -> &[NodeVersion] {
        &self.versions
    }
}

/// The composed version state of a set of layers: one stack per present node,
/// plus tombstones for removed nodes.
///
/// Composition unions by node id. A later version replaces the earlier latest
/// one, but a repeated content digest never grows a stack, so a merge whose two
/// parent layers repeat the same change counts it once. A removal tombstones the
/// node; a later add revives it.
#[derive(Clone, Debug, Default)]
pub struct VersionState {
    stacks: BTreeMap<String, VersionStack>,
    removed: BTreeSet<String>,
}

impl VersionState {
    /// An empty state.
    pub fn new() -> Self {
        Self::default()
    }

    /// Union one layer into this state.
    pub fn apply(&mut self, layer: &ChangeLayer) {
        for (node, record) in &layer.records {
            match record.kind {
                ChangeKind::Removed => {
                    self.stacks.remove(node);
                    self.removed.insert(node.clone());
                }
                ChangeKind::Added | ChangeKind::Changed => {
                    if let Some(version) = &record.version {
                        self.push_version(version.clone());
                    }
                }
            }
        }
    }

    /// Compose layers in iteration order.
    pub fn compose<'a>(layers: impl IntoIterator<Item = &'a ChangeLayer>) -> Self {
        let mut state = Self::new();
        for layer in layers {
            state.apply(layer);
        }
        state
    }

    /// Union another state into this one, used when a merge has no cached edge:
    /// present nodes merge their stacks and tombstones win only where the other
    /// state has one.
    fn absorb(&mut self, other: &VersionState) {
        for stack in other.stacks.values() {
            for version in &stack.versions {
                self.push_version(version.clone());
            }
            // The stack's encounter order does not necessarily end at its
            // current version (a revert reuses an earlier entry), so replay the
            // current version last to preserve which one is newest.
            if let Some(current) = stack.current.and_then(|index| stack.versions.get(index)) {
                self.push_version(current.clone());
            }
        }
        for node in &other.removed {
            self.stacks.remove(node);
            self.removed.insert(node.clone());
        }
    }

    /// Add one version, reviving a tombstoned node and keeping a digest the
    /// stack already holds as one entry. A repeated digest updates that entry's
    /// path and origin to the newest occurrence and becomes current again, so
    /// reverting content never grows the stack and never leaves a stale path.
    fn push_version(&mut self, version: NodeVersion) {
        let node = version.node.clone();
        self.removed.remove(&node);
        let stack = self
            .stacks
            .entry(node.clone())
            .or_insert_with(|| VersionStack::new(&node));
        match stack
            .versions
            .iter()
            .position(|existing| existing.digest == version.digest)
        {
            Some(index) => {
                stack.versions[index] = version;
                stack.current = Some(index);
            }
            None => {
                stack.versions.push(version);
                stack.current = Some(stack.versions.len() - 1);
            }
        }
    }

    /// The newest version of `node`, if it is present.
    pub fn latest(&self, node: &str) -> Option<&NodeVersion> {
        self.stack(node)
            .and_then(|stack| stack.current.and_then(|index| stack.versions.get(index)))
    }

    /// Whether `node` is present (not removed).
    pub fn contains(&self, node: &str) -> bool {
        self.stacks.contains_key(node)
    }

    /// The number of present unique node ids.
    pub fn len(&self) -> usize {
        self.stacks.len()
    }

    /// Whether no node is present.
    pub fn is_empty(&self) -> bool {
        self.stacks.is_empty()
    }

    /// The present node ids, sorted.
    pub fn nodes(&self) -> impl Iterator<Item = &str> {
        self.stacks.keys().map(String::as_str)
    }

    /// One node's version stack, if present.
    pub fn stack(&self, node: &str) -> Option<&VersionStack> {
        self.stacks.get(node)
    }

    /// Every present node's stack, sorted by node id.
    pub fn stacks(&self) -> impl Iterator<Item = &VersionStack> {
        self.stacks.values()
    }

    /// Counts over this state.
    pub fn summary(&self) -> VersionSummary {
        VersionSummary {
            nodes: self.stacks.len(),
            versions: self.stacks.values().map(VersionStack::len).sum(),
            removed: self.removed.len(),
        }
    }
}

// ---------------------------------------------------------------------------
// Range accumulation over the DAG
// ---------------------------------------------------------------------------

/// Precomputed layers by edge.
#[derive(Clone, Debug, Default)]
pub struct LayerCache {
    layers: BTreeMap<EdgeKey, ChangeLayer>,
}

impl LayerCache {
    /// An empty cache.
    pub fn new() -> Self {
        Self::default()
    }

    /// Store `layer` under its edge, replacing an older layer for that edge.
    pub fn insert(&mut self, layer: ChangeLayer) {
        self.layers.insert(layer.edge().clone(), layer);
    }

    /// The layer for `edge`.
    pub fn get(&self, edge: &EdgeKey) -> Option<&ChangeLayer> {
        self.layers.get(edge)
    }

    /// The number of cached edges.
    pub fn len(&self) -> usize {
        self.layers.len()
    }

    /// Whether nothing is cached.
    pub fn is_empty(&self) -> bool {
        self.layers.is_empty()
    }
}

/// Compose the version state over `(base, tip]` from cached parent -> child layers.
///
/// Revisions are visited in DAG order (parents before children). A revision's
/// state is rebuilt from one parent's snapshot plus the cached layer for that
/// edge, never by summing every incoming merge delta: both parent layers describe
/// the same merge tree, so applying both would double count a node the merge
/// already contains. The first parent with a cached layer wins, which keeps the
/// result deterministic. When no incoming edge is cached the parent snapshots are
/// unioned instead, so branch content still appears; ancestors are absorbed before
/// their descendants (unrelated parents keep their declared order) so a
/// more-derived parent's content and tombstones are applied last and cannot be
/// regressed by an ancestor they already contain.
///
/// The base is the starting point and contributes an empty snapshot: changes
/// before it are outside the range.
pub fn compose_range(dag: &HistoryDag, cache: &LayerCache, base: &str, tip: &str) -> VersionState {
    let order = dag.range_revisions(base, tip);
    let mut states: BTreeMap<String, VersionState> = BTreeMap::new();
    for revision in order {
        let parents = dag.parents(&revision).unwrap_or(&[]);

        let mut snapshot = None;
        for parent in parents {
            let edge = EdgeKey::new(RevisionId::commit(parent), RevisionId::commit(&revision));
            if let Some(layer) = cache.get(&edge) {
                // Only a parent inside the range (or the base itself, which is
                // the range's starting point) may seed the snapshot. A cached
                // edge from before the base would replay pre-base changes and
                // pre-empt a valid in-range parent edge, so keep looking.
                let parent_state = if parent == base {
                    Some(VersionState::new())
                } else {
                    states.get(parent).cloned()
                };
                if let Some(mut state) = parent_state {
                    state.apply(layer);
                    snapshot = Some(state);
                    break;
                }
            }
        }

        let state = snapshot.unwrap_or_else(|| {
            // Order the available parent snapshots so every ancestor precedes
            // its descendants. Insertion keeps the declared order for unrelated
            // parents while making the result independent of where an ancestor
            // appears in the parent list.
            let mut ordered: Vec<(&str, &VersionState)> = Vec::new();
            let mut seen = BTreeSet::new();
            for parent in parents {
                let parent = parent.as_str();
                if !seen.insert(parent) {
                    continue;
                }
                let Some(parent_state) = states.get(parent) else {
                    continue;
                };
                let position = ordered
                    .iter()
                    .position(|(other, _)| dag.is_ancestor(parent, other))
                    .unwrap_or(ordered.len());
                ordered.insert(position, (parent, parent_state));
            }

            let mut union = VersionState::new();
            for (_, parent_state) in ordered {
                union.absorb(parent_state);
            }
            union
        });
        states.insert(revision, state);
    }
    states.get(tip).cloned().unwrap_or_default()
}

// ---------------------------------------------------------------------------
// Progressive cache
// ---------------------------------------------------------------------------

/// How complete a cached answer is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Coverage {
    /// A quick answer that a final one may upgrade.
    Provisional,
    /// A complete answer, immutable for its revision identity.
    Final,
}

/// What applying an answer to the cache did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CacheStatus {
    /// A new edge was cached.
    Inserted,
    /// A provisional answer became final.
    Upgraded,
    /// A provisional answer was replaced by newer content.
    Replaced,
    /// The same answer was already cached.
    Unchanged,
    /// The request had been superseded.
    Stale,
    /// A final answer disagreed with the cached final one.
    Conflicting,
}

/// A cache request token. Newer requests supersede older ones.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct RequestId(u64);

/// A working-tree content generation. Bumping it invalidates the old content.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct WorkingTreeKey(u64);

/// One cached layer and how complete it is.
#[derive(Clone, Debug)]
struct CachedLayer {
    layer: ChangeLayer,
    coverage: Coverage,
}

/// The progressive cache behind the history view.
///
/// Requests are generation tokens: an answer for a superseded request is
/// [`CacheStatus::Stale`] and is dropped. Final layers are immutable by revision
/// identity (the edge), so a disagreeing final answer is [`CacheStatus::Conflicting`]
/// rather than an overwrite. Working-tree content is separate, generation
/// scoped and keyed by its edge: a bump invalidates the old content while
/// immutable revision layers survive, and one head's working layer is never
/// returned for another head's pseudo-change.
#[derive(Clone, Debug)]
pub struct HistoryCache {
    current_request: RequestId,
    next_request: u64,
    layers: BTreeMap<EdgeKey, CachedLayer>,
    working_key: WorkingTreeKey,
    working: BTreeMap<EdgeKey, ChangeLayer>,
}

impl Default for HistoryCache {
    fn default() -> Self {
        Self::new()
    }
}

impl HistoryCache {
    /// An empty cache at generation zero.
    pub fn new() -> Self {
        HistoryCache {
            current_request: RequestId(0),
            next_request: 0,
            layers: BTreeMap::new(),
            working_key: WorkingTreeKey(0),
            working: BTreeMap::new(),
        }
    }

    /// Start a request; every older request becomes stale.
    pub fn request(&mut self) -> RequestId {
        self.next_request = self.next_request.wrapping_add(1);
        self.current_request = RequestId(self.next_request);
        self.current_request
    }

    /// Whether `request` is the newest one.
    pub fn is_current(&self, request: RequestId) -> bool {
        request == self.current_request
    }

    /// Apply an answer for `request`.
    ///
    /// A stale request inserts nothing. A new edge is [`CacheStatus::Inserted`].
    /// Provisional coverage upgrades to final ([`CacheStatus::Upgraded`]) when the
    /// content agrees, and is replaced ([`CacheStatus::Replaced`]) when the final
    /// content differs. A final layer never changes: the same content is
    /// [`CacheStatus::Unchanged`] and different content is
    /// [`CacheStatus::Conflicting`].
    ///
    /// Working-tree edges are not revision-cache entries: their content is
    /// tracked separately by [`Self::set_working_tree`] and its generation key,
    /// so applying one changes nothing and is refused as [`CacheStatus::Stale`].
    pub fn apply(
        &mut self,
        request: RequestId,
        layer: ChangeLayer,
        coverage: Coverage,
    ) -> CacheStatus {
        if !self.is_current(request) {
            return CacheStatus::Stale;
        }
        let edge = layer.edge().clone();
        if edge.parent().is_working_tree() || edge.child().is_working_tree() {
            return CacheStatus::Stale;
        }
        match self.layers.get_mut(&edge) {
            None => {
                self.layers.insert(edge, CachedLayer { layer, coverage });
                CacheStatus::Inserted
            }
            Some(existing) if existing.coverage == Coverage::Final => {
                if existing.layer == layer {
                    CacheStatus::Unchanged
                } else {
                    CacheStatus::Conflicting
                }
            }
            Some(existing) => match coverage {
                Coverage::Provisional => {
                    if existing.layer == layer {
                        CacheStatus::Unchanged
                    } else {
                        existing.layer = layer;
                        CacheStatus::Replaced
                    }
                }
                Coverage::Final if existing.layer == layer => {
                    existing.coverage = Coverage::Final;
                    CacheStatus::Upgraded
                }
                Coverage::Final => {
                    existing.layer = layer;
                    existing.coverage = Coverage::Final;
                    CacheStatus::Replaced
                }
            },
        }
    }

    /// The coverage cached for `edge`.
    pub fn coverage(&self, edge: &EdgeKey) -> Option<Coverage> {
        self.layers.get(edge).map(|cached| cached.coverage)
    }

    /// The layer cached for `edge`.
    pub fn layer(&self, edge: &EdgeKey) -> Option<&ChangeLayer> {
        self.layers.get(edge).map(|cached| &cached.layer)
    }

    /// The edges among `edges` that still need computing, in input order.
    ///
    /// Working-tree edges are tracked separately by [`Self::working_tree`] and
    /// their generation key, so they are not reported here.
    pub fn missing(&self, edges: &[EdgeKey]) -> Vec<EdgeKey> {
        edges
            .iter()
            .filter(|edge| {
                !edge.parent().is_working_tree()
                    && !edge.child().is_working_tree()
                    && !self.layers.contains_key(edge)
            })
            .cloned()
            .collect()
    }

    /// The current working-tree generation key.
    pub fn working_key(&self) -> WorkingTreeKey {
        self.working_key
    }

    /// Invalidate the current working-tree content and return the next key.
    pub fn bump_working(&mut self) -> WorkingTreeKey {
        self.working_key = WorkingTreeKey(self.working_key.0.wrapping_add(1));
        self.working.clear();
        self.working_key
    }

    /// Store working-tree content for `key`, under its own edge. Returns
    /// `false` for an invalidated key; content for the same edge is replaced.
    pub fn set_working_tree(&mut self, key: WorkingTreeKey, layer: ChangeLayer) -> bool {
        if key != self.working_key {
            return false;
        }
        self.working.insert(layer.edge().clone(), layer);
        true
    }

    /// The working-tree content for `key`, if that generation is current.
    ///
    /// This edge-less lookup can only answer while one working edge is cached;
    /// callers that know the edge use [`Self::working_tree_for`].
    pub fn working_tree(&self, key: WorkingTreeKey) -> Option<&ChangeLayer> {
        if key != self.working_key || self.working.len() != 1 {
            return None;
        }
        self.working.values().next()
    }

    /// The working-tree content for `key` and `edge`, if both are current.
    pub fn working_tree_for(
        &self,
        key: WorkingTreeKey,
        edge: &EdgeKey,
    ) -> Option<&ChangeLayer> {
        if key != self.working_key {
            return None;
        }
        self.working.get(edge)
    }
}

// ---------------------------------------------------------------------------
// Temporary reveal over base expansion state
// ---------------------------------------------------------------------------

/// Limits for a temporary reveal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RevealConfig {
    /// The maximum number of nodes a reveal may add.
    pub cap: usize,
}

impl RevealConfig {
    /// A reveal capped at `cap` new nodes.
    pub fn new(cap: usize) -> Self {
        RevealConfig { cap }
    }
}

/// The outcome of a temporary reveal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RevealResult {
    /// The user's expansion union the revealed nodes.
    pub expanded: BTreeSet<String>,
    /// The newly revealed nodes only.
    pub revealed: BTreeSet<String>,
    /// Whether the cap stopped a path early.
    pub capped: bool,
}

/// For each changed revision (sorted), add its first-parent path upward.
///
/// `base` is never mutated. At most `config.cap` new nodes (nodes not already in
/// `base`) are added; a path that would add more sets `capped` and stops.
pub fn reveal_for_changes(
    dag: &HistoryDag,
    base: &BTreeSet<String>,
    changed: &BTreeSet<String>,
    config: RevealConfig,
) -> RevealResult {
    let mut revealed = BTreeSet::new();
    let mut capped = false;
    'paths: for revision in changed {
        for node in dag.first_parent_path(revision) {
            if base.contains(&node) || revealed.contains(&node) {
                continue;
            }
            if revealed.len() >= config.cap {
                capped = true;
                break 'paths;
            }
            revealed.insert(node);
        }
    }
    let mut expanded = base.clone();
    expanded.extend(revealed.iter().cloned());
    RevealResult {
        expanded,
        revealed,
        capped,
    }
}
