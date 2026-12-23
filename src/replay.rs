//! Pure replay and accumulated-range model for the graph history overlay.
//!
//! Everything here works on already-listed history entries/refs, the pure
//! [`HistoryDag`] and answered [`DiffResult`]s. Nothing touches the UI, the
//! filesystem, a process or a VCS: the module is a plain data projection that
//! later stages drive from background workers.

#![allow(dead_code)] // Pure core stage: the history overlay adopts these APIs in Stage 4B.

use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use crate::diff_engine::{DiffResult, DiffSide, Mark};
use crate::history::{ChangeKind, HistoryDag, RevisionId};
use crate::history_view::{history_rows, HistoryPath};
use crate::revisions::{HistoryEntry, HistoryRef};

/// One branch tip: a named ref/bookmark or a synthetic branch inferred from an
/// un-ref'd row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BranchHead {
    pub branch: String,
    pub revision: String,
    pub current: bool,
}

/// List branch heads from a revision listing and named refs.
///
/// Real refs come first in ref order, preserving their `current` flag. Every
/// distinct branch label that appears in the projected rows without a real ref
/// contributes one synthetic head at its newest row.
pub fn branch_heads(entries: &[HistoryEntry], refs: &[HistoryRef]) -> Vec<BranchHead> {
    let mut heads = Vec::new();
    let mut ref_names = BTreeSet::new();
    for named in refs {
        ref_names.insert(named.name.clone());
        heads.push(BranchHead {
            branch: named.name.clone(),
            revision: named.revision.clone(),
            current: named.current,
        });
    }

    let current = ReplaySelection::current_branch_label(entries, refs);
    let rows = history_rows(entries, refs);
    let mut synthetic = BTreeSet::new();
    for row in rows {
        if ref_names.contains(&row.branch) || !synthetic.insert(row.branch.clone()) {
            continue;
        }
        heads.push(BranchHead {
            branch: row.branch.clone(),
            revision: row.revision,
            current: current.as_deref() == Some(row.branch.as_str()),
        });
    }
    heads
}

/// Every revision reachable from `start`, including `start` itself. Undescribed
/// starts are still included, but contribute no parents.
fn reachable(dag: &HistoryDag, start: &str) -> BTreeSet<String> {
    let mut seen = BTreeSet::new();
    let mut pending = vec![start.to_string()];
    while let Some(id) = pending.pop() {
        if !seen.insert(id.clone()) {
            continue;
        }
        if let Some(parents) = dag.parents(&id) {
            for parent in parents {
                if !seen.contains(parent) {
                    pending.push(parent.clone());
                }
            }
        }
    }
    seen
}

/// The fork base for `head` against `other_heads`.
///
/// Walk `head`'s first-parent path from root toward head and find the oldest
/// commit not reachable from any other head. The fork base is that commit's
/// first parent; when every commit is reachable, or the exclusive commit is a
/// root, the root fallback is the last commit on the path. An undescribed head
/// is its own base.
pub fn fork_base(dag: &HistoryDag, head: &str, other_heads: &[String]) -> String {
    let path = dag.first_parent_path(head);
    if path.is_empty() {
        return head.to_string();
    }
    let mut covered = BTreeSet::new();
    for other in other_heads {
        covered.extend(reachable(dag, other));
    }
    let root = path.last().cloned().unwrap_or_else(|| head.to_string());
    // path is newest-first, so the oldest exclusive commit has the largest
    // index. A cyclic path can make its first parent a *newer* commit on the
    // path; only an older parent (a larger index) is a valid fork base.
    let Some(exclusive_index) = path
        .iter()
        .enumerate()
        .rev()
        .find_map(|(index, revision)| (!covered.contains(revision)).then_some(index))
    else {
        return root;
    };
    let exclusive = &path[exclusive_index];
    if let Some(parent) = dag.parents(exclusive).and_then(|parents| parents.first()) {
        if path
            .iter()
            .enumerate()
            .any(|(index, revision)| index > exclusive_index && revision == parent)
        {
            return parent.clone();
        }
    }
    root
}

/// The replay track of one selected branch: its head, range base, current
/// focus and the ordered positions the focus steps through.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BranchTrack {
    pub branch: String,
    pub head: String,
    pub base: String,
    pub focus: RevisionId,
    pub positions: Vec<RevisionId>,
    pub base_overridden: bool,
}

/// The positions from `base` to `head` along the first-parent path, oldest
/// first, followed by the working-tree pseudo position when `working_tree` is
/// set. Returns `None` when the head is undescribed or `base` is not on the
/// head's first-parent path.
fn build_positions(
    dag: &HistoryDag,
    head: &str,
    base: &str,
    working_tree: bool,
) -> Option<Vec<RevisionId>> {
    let path = dag.first_parent_path(head);
    if path.is_empty() {
        return None;
    }
    let base_index = path.iter().position(|revision| revision == base)?;
    let mut positions: Vec<RevisionId> = path[..=base_index]
        .iter()
        .rev()
        .map(|revision| RevisionId::commit(revision))
        .collect();
    if working_tree {
        positions.push(RevisionId::WorkingTree);
    }
    Some(positions)
}

impl BranchTrack {
    fn new(branch: &str, head: &str, base: &str, dag: &HistoryDag, working_tree: bool) -> Self {
        let mut positions = build_positions(dag, head, base, working_tree).unwrap_or_else(|| {
            let mut fallback = vec![RevisionId::commit(head)];
            if working_tree {
                fallback.push(RevisionId::WorkingTree);
            }
            fallback
        });
        let focus = if working_tree && positions.iter().any(RevisionId::is_working_tree) {
            RevisionId::WorkingTree
        } else {
            RevisionId::commit(head)
        };
        if !positions.contains(&focus) {
            positions = vec![focus.clone()];
        }
        BranchTrack {
            branch: branch.to_string(),
            head: head.to_string(),
            base: base.to_string(),
            focus,
            positions,
            base_overridden: false,
        }
    }

    fn includes_working_tree(&self) -> bool {
        self.positions.iter().any(RevisionId::is_working_tree)
    }

    /// Replace the base and positions while preserving the focus whenever the
    /// new positions still contain it.
    fn rebuild(&mut self, base: &str, dag: &HistoryDag, overridden: bool) -> bool {
        let working_tree = self.includes_working_tree();
        let Some(positions) = build_positions(dag, &self.head, base, working_tree) else {
            return false;
        };
        let focus = if positions.contains(&self.focus) {
            self.focus.clone()
        } else {
            positions
                .first()
                .cloned()
                .unwrap_or_else(|| self.focus.clone())
        };
        self.base = base.to_string();
        self.positions = positions;
        self.focus = focus;
        self.base_overridden = overridden;
        true
    }

    /// The index of the focus in [`Self::positions`].
    pub fn focus_index(&self) -> Option<usize> {
        self.positions
            .iter()
            .position(|position| position == &self.focus)
    }

    /// The `(base, focus)` comparison range this track currently asks for.
    pub fn range(&self) -> (DiffSide, DiffSide) {
        (
            side_from_revision(&RevisionId::commit(&self.base)),
            side_from_revision(&self.focus),
        )
    }

    /// Focus `revision` when it is one of the track's positions.
    pub fn set_focus(&mut self, revision: RevisionId) -> bool {
        if self.positions.contains(&revision) {
            self.focus = revision;
            true
        } else {
            false
        }
    }

    /// Move the focus `delta` positions, clamped at both ends. Returns whether
    /// the focus actually moved.
    pub fn step_focus(&mut self, delta: isize) -> bool {
        let Some(index) = self.focus_index() else {
            return false;
        };
        if self.positions.is_empty() {
            return false;
        }
        let last = self.positions.len() - 1;
        let target = (index as isize)
            .saturating_add(delta)
            .clamp(0, last as isize) as usize;
        if target == index {
            return false;
        }
        self.focus = self.positions[target].clone();
        true
    }

    /// Whether the focus is the working-tree pseudo position.
    pub fn is_working_tree_focus(&self) -> bool {
        self.focus.is_working_tree()
    }
}

/// The diff side naming one history revision.
fn side_from_revision(revision: &RevisionId) -> DiffSide {
    match revision {
        RevisionId::Commit(id) => DiffSide::Revision(id.clone()),
        RevisionId::WorkingTree => DiffSide::WorkingTree,
    }
}

/// Which branches are selected and replayed, in selection order with the
/// primary (last selected) branch at the end.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ReplaySelection {
    tracks: Vec<BranchTrack>,
}

impl ReplaySelection {
    /// An empty selection.
    pub fn new() -> Self {
        Self::default()
    }

    /// The default branch label: the checked-out ref's name, else the first
    /// projected row's branch label.
    pub fn current_branch_label(entries: &[HistoryEntry], refs: &[HistoryRef]) -> Option<String> {
        if let Some(current) = refs.iter().find(|named| named.current) {
            return Some(current.name.clone());
        }
        history_rows(entries, refs)
            .into_iter()
            .next()
            .map(|row| row.branch)
    }

    fn other_heads(heads: &[BranchHead], branch: &str) -> Vec<String> {
        heads
            .iter()
            .filter(|head| head.branch != branch)
            .map(|head| head.revision.clone())
            .collect()
    }

    /// Default selection from a fresh listing: the current branch only, with
    /// its fork/root base and working-tree focus.
    pub fn from_listing(entries: &[HistoryEntry], refs: &[HistoryRef], dag: &HistoryDag) -> Self {
        let heads = branch_heads(entries, refs);
        let Some(current) = Self::current_branch_label(entries, refs) else {
            return Self::new();
        };
        let Some(head) = heads.iter().find(|head| head.branch == current) else {
            return Self::new();
        };
        let other = Self::other_heads(&heads, &head.branch);
        let base = fork_base(dag, &head.revision, &other);
        let track = BranchTrack::new(&head.branch, &head.revision, &base, dag, true);
        ReplaySelection {
            tracks: vec![track],
        }
    }

    /// Select or deselect `branch`. Selecting appends it and makes it primary;
    /// deselecting the primary promotes the previous last-selected branch.
    pub fn toggle_branch(
        &mut self,
        branch: &str,
        heads: &[BranchHead],
        entries: &[HistoryEntry],
        refs: &[HistoryRef],
        dag: &HistoryDag,
    ) -> bool {
        if let Some(index) = self.tracks.iter().position(|track| track.branch == branch) {
            self.tracks.remove(index);
            return true;
        }
        let Some(head) = heads.iter().find(|head| head.branch == branch) else {
            return false;
        };
        let current = Self::current_branch_label(entries, refs).as_deref() == Some(branch);
        let other = Self::other_heads(heads, branch);
        let base = fork_base(dag, &head.revision, &other);
        self.tracks.push(BranchTrack::new(
            &head.branch,
            &head.revision,
            &base,
            dag,
            current,
        ));
        true
    }

    /// Make an already selected branch primary without dropping any branch,
    /// preserving its focus and base.
    pub fn promote_branch(&mut self, branch: &str) -> bool {
        let Some(index) = self.tracks.iter().position(|track| track.branch == branch) else {
            return false;
        };
        if index + 1 == self.tracks.len() {
            return true;
        }
        let track = self.tracks.remove(index);
        self.tracks.push(track);
        true
    }

    /// Whether `branch` is selected.
    pub fn is_selected(&self, branch: &str) -> bool {
        self.tracks.iter().any(|track| track.branch == branch)
    }

    /// The primary branch: the last selected one.
    pub fn primary(&self) -> Option<&str> {
        self.tracks.last().map(|track| track.branch.as_str())
    }

    /// The primary branch's track.
    pub fn primary_track(&self) -> Option<&BranchTrack> {
        self.tracks.last()
    }

    /// One selected branch's track.
    pub fn track(&self, branch: &str) -> Option<&BranchTrack> {
        self.tracks.iter().find(|track| track.branch == branch)
    }

    /// One selected branch's track, mutably.
    pub fn track_mut(&mut self, branch: &str) -> Option<&mut BranchTrack> {
        self.tracks.iter_mut().find(|track| track.branch == branch)
    }

    /// Tracks in merge order: selection order with the primary last.
    pub fn merge_order(&self) -> Vec<&BranchTrack> {
        self.tracks.iter().collect()
    }

    /// Selected branch names in selection order.
    pub fn selected_branches(&self) -> Vec<&str> {
        self.tracks
            .iter()
            .map(|track| track.branch.as_str())
            .collect()
    }

    /// Set `branch`'s focus to a position on its track.
    pub fn set_focus(&mut self, branch: &str, revision: RevisionId) -> bool {
        self.track_mut(branch)
            .is_some_and(|track| track.set_focus(revision))
    }

    /// Step the primary branch's focus by `delta`.
    pub fn step_primary_focus(&mut self, delta: isize) -> bool {
        self.tracks
            .last_mut()
            .is_some_and(|track| track.step_focus(delta))
    }

    /// Override `branch`'s base to `base`, which must lie on the branch's
    /// first-parent path.
    pub fn set_base(&mut self, branch: &str, base: &str, dag: &HistoryDag) -> bool {
        let Some(track) = self.track_mut(branch) else {
            return false;
        };
        if !dag
            .first_parent_path(&track.head)
            .iter()
            .any(|revision| revision == base)
        {
            return false;
        }
        track.rebuild(base, dag, true)
    }

    /// Reset `branch`'s base to its computed fork base against `other_heads`.
    pub fn reset_base(&mut self, branch: &str, other_heads: &[String], dag: &HistoryDag) -> bool {
        let Some(track) = self.track_mut(branch) else {
            return false;
        };
        let base = fork_base(dag, &track.head, other_heads);
        track.rebuild(&base, dag, false)
    }
}

/// Where one node mark came from: the branch and its `(from, to)` result sides.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MarkProvenance {
    pub branch: String,
    pub from: DiffSide,
    pub to: DiffSide,
    pub mark: Mark,
}

/// The merged accumulated view across every selected branch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AccumulatedView {
    /// Final node marks: last branch in merge order (primary last) wins.
    pub marks: BTreeMap<String, Mark>,
    /// The winning branch and sides for each mark.
    pub provenance: BTreeMap<String, MarkProvenance>,
    /// Ids finally marked added.
    pub added: BTreeSet<String>,
    /// Ids finally marked removed.
    pub removed: BTreeSet<String>,
    /// Ids finally marked changed.
    pub changed: BTreeSet<String>,
    /// Merged connector edge marks with priority Removed > Added > Changed.
    pub edge_marks: BTreeMap<(String, String), Mark>,
    /// Concise changed summaries per node id, for the inspector/Details.
    pub changed_summaries: BTreeMap<String, String>,
    /// Deduplicated affected paths of marked nodes.
    pub paths: Vec<HistoryPath>,
    /// The snapshot side the canvas should display: the primary focus side.
    pub display_side: DiffSide,
    /// Unique base sides of contributing tracks that removed nodes, primary first.
    pub removed_sides: Vec<DiffSide>,
}

fn mark_priority(mark: Mark) -> u8 {
    match mark {
        Mark::Removed => 3,
        Mark::Added => 2,
        Mark::Changed => 1,
    }
}

fn merge_edge_mark(
    edges: &mut BTreeMap<(String, String), Mark>,
    edge: (String, String),
    mark: Mark,
) {
    match edges.get(&edge) {
        Some(existing) if mark_priority(*existing) >= mark_priority(mark) => {}
        _ => {
            edges.insert(edge, mark);
        }
    }
}

fn mark_to_kind(mark: Mark) -> ChangeKind {
    match mark {
        Mark::Added => ChangeKind::Added,
        Mark::Removed => ChangeKind::Removed,
        Mark::Changed => ChangeKind::Changed,
    }
}

fn kind_rank(kind: ChangeKind) -> u8 {
    match kind {
        ChangeKind::Added => 0,
        ChangeKind::Removed => 1,
        ChangeKind::Changed => 2,
    }
}

/// The directed edges of one connector record: head pins run connector → target
/// and tail pins run target → connector, skipping self-pins.
fn connector_edges(connector: &str, record: &deccy::record::Record) -> Vec<(String, String)> {
    if record.kind != deccy::record::Kind::Connector {
        return Vec::new();
    }
    let mut edges = Vec::new();
    for pin in &record.head {
        if pin.id != connector {
            edges.push((connector.to_string(), pin.id.clone()));
        }
    }
    for pin in &record.tail {
        if pin.id != connector {
            edges.push((pin.id.clone(), connector.to_string()));
        }
    }
    edges
}

fn pin_edge(connector: &str, end: deccy::diff::End, target: &str) -> (String, String) {
    match end {
        deccy::diff::End::Head => (connector.to_string(), target.to_string()),
        deccy::diff::End::Tail => (target.to_string(), connector.to_string()),
    }
}

fn summarize_change(change: &deccy::diff::NodeChange) -> String {
    let mut parts: Vec<String> = change
        .fields
        .iter()
        .map(|field| field.name().to_string())
        .collect();
    if change.prose.is_some() {
        parts.push("prose".to_string());
    }
    if !change.claims.is_empty() {
        parts.push("claims".to_string());
    }
    if !change.pins.is_empty() {
        parts.push("pins".to_string());
    }
    if parts.is_empty() {
        "changed".to_string()
    } else {
        parts.join(", ")
    }
}

pub(crate) fn add_result_edges(
    map: &mut BTreeMap<(String, String), Mark>,
    result: &DiffResult,
) {
    collect_edges(map, result);
}

fn collect_edges(map: &mut BTreeMap<(String, String), Mark>, result: &DiffResult) {
    for summary in &result.graph.added {
        let Some(entry) = result.to_snapshot.node(&summary.id) else {
            continue;
        };
        for edge in connector_edges(&summary.id, &entry.node.record) {
            merge_edge_mark(map, edge, Mark::Added);
        }
    }
    for summary in &result.graph.removed {
        let Some(entry) = result.from_snapshot.node(&summary.id) else {
            continue;
        };
        for edge in connector_edges(&summary.id, &entry.node.record) {
            merge_edge_mark(map, edge, Mark::Removed);
        }
    }
    for change in &result.graph.changed {
        let from_entry = result.from_snapshot.node(&change.id);
        let to_entry = result.to_snapshot.node(&change.id);
        let is_connector = to_entry
            .or(from_entry)
            .is_some_and(|entry| entry.node.record.kind == deccy::record::Kind::Connector);
        if !is_connector {
            continue;
        }
        // Pin-specific changes refine the edge mark; unchanged pins of a changed
        // connector still count as changed edges.
        let mut pin_marks: BTreeMap<(u8, String), Mark> = BTreeMap::new();
        for pin_change in &change.pins {
            let mark = match pin_change {
                deccy::diff::PinChange::Added { .. } => Mark::Added,
                deccy::diff::PinChange::Removed { .. } => Mark::Removed,
                deccy::diff::PinChange::Repinned { .. } => Mark::Changed,
            };
            let end_rank = match pin_change.end() {
                deccy::diff::End::Head => 0u8,
                deccy::diff::End::Tail => 1u8,
            };
            pin_marks.insert((end_rank, pin_change.id().to_string()), mark);
        }
        let mut seen = BTreeSet::new();
        for entry in [from_entry, to_entry].into_iter().flatten() {
            let record = &entry.node.record;
            for (end, pins) in [
                (deccy::diff::End::Head, record.head.as_slice()),
                (deccy::diff::End::Tail, record.tail.as_slice()),
            ] {
                for pin in pins {
                    if pin.id == change.id {
                        continue;
                    }
                    let end_rank = match end {
                        deccy::diff::End::Head => 0u8,
                        deccy::diff::End::Tail => 1u8,
                    };
                    let key = (end_rank, pin.id.clone());
                    if !seen.insert(key.clone()) {
                        continue;
                    }
                    let mark = pin_marks.get(&key).copied().unwrap_or(Mark::Changed);
                    merge_edge_mark(map, pin_edge(&change.id, end, &pin.id), mark);
                }
            }
        }
    }
}

fn record_paths(
    record: &deccy::record::Record,
    node: &str,
    kind: ChangeKind,
    mut push: impl FnMut(String, String, ChangeKind),
) {
    for path in record.claims.keys() {
        push(node.to_string(), path.clone(), kind);
    }
    if let Some(path) = &record.rationale {
        push(node.to_string(), path.clone(), kind);
    }
}

fn snapshot_paths(
    result: &DiffResult,
    node: &str,
    mark: Mark,
    push: impl FnMut(String, String, ChangeKind),
) {
    let kind = mark_to_kind(mark);
    match mark {
        Mark::Added => {
            if let Some(entry) = result.to_snapshot.node(node) {
                record_paths(&entry.node.record, node, kind, push);
            }
        }
        Mark::Removed => {
            if let Some(entry) = result.from_snapshot.node(node) {
                record_paths(&entry.node.record, node, kind, push);
            }
        }
        Mark::Changed => {
            let mut push = push;
            if let Some(entry) = result.from_snapshot.node(node) {
                record_paths(&entry.node.record, node, kind, &mut push);
            }
            if let Some(entry) = result.to_snapshot.node(node) {
                record_paths(&entry.node.record, node, kind, &mut push);
            }
        }
    }
}

impl AccumulatedView {
    /// Merge the selected branches' results in selection order (primary last).
    ///
    /// Node marks are last-wins, edge marks combine with
    /// `Removed > Added > Changed`, `removed_sides` are unique per contributing
    /// track with the primary first, and affected paths are derived from the
    /// winning provenance's snapshots.
    pub fn from_results(
        selection: &ReplaySelection,
        results: &BTreeMap<String, DiffResult>,
    ) -> Self {
        Self::from_results_with(selection, |branch| results.get(branch))
    }

    /// Like [`Self::from_results`], but over shared `Rc<DiffResult>` caches so
    /// the UI can merge replay results without deep-cloning every snapshot.
    pub fn from_results_rc(
        selection: &ReplaySelection,
        results: &BTreeMap<String, Rc<DiffResult>>,
    ) -> Self {
        Self::from_results_with(selection, |branch| {
            results.get(branch).map(|result| result.as_ref())
        })
    }

    fn from_results_with<'a>(
        selection: &ReplaySelection,
        result_for: impl Fn(&str) -> Option<&'a DiffResult>,
    ) -> Self {
        let tracks = selection.merge_order();
        let mut marks = BTreeMap::new();
        let mut provenance = BTreeMap::new();
        let mut edge_marks = BTreeMap::new();
        let mut changed_summaries = BTreeMap::new();

        for track in &tracks {
            let Some(result) = result_for(&track.branch) else {
                continue;
            };
            for (node, mark) in &result.marks {
                marks.insert(node.clone(), *mark);
                provenance.insert(
                    node.clone(),
                    MarkProvenance {
                        branch: track.branch.clone(),
                        from: result.from.clone(),
                        to: result.to.clone(),
                        mark: *mark,
                    },
                );
            }
            collect_edges(&mut edge_marks, result);
            for change in &result.graph.changed {
                changed_summaries.insert(change.id.clone(), summarize_change(change));
            }
        }

        let mut added = BTreeSet::new();
        let mut removed = BTreeSet::new();
        let mut changed = BTreeSet::new();
        for (node, mark) in &marks {
            match mark {
                Mark::Added => {
                    added.insert(node.clone());
                }
                Mark::Removed => {
                    removed.insert(node.clone());
                }
                Mark::Changed => {
                    changed.insert(node.clone());
                }
            }
        }
        changed_summaries.retain(|node, _| changed.contains(node));

        // Paths from each final mark's winning branch and snapshots. A single
        // selected branch keeps the result's own pointer list verbatim (claims
        // and rationale); merging several branches deduplicates by
        // (node, path, kind).
        let paths: Vec<HistoryPath> = if tracks.len() == 1 {
            let mut raw = Vec::new();
            for (node, mark) in &marks {
                let Some(prov) = provenance.get(node) else {
                    continue;
                };
                let Some(result) = result_for(&prov.branch) else {
                    continue;
                };
                snapshot_paths(result, node, *mark, |node, path, kind| {
                    raw.push(HistoryPath { node, path, kind });
                });
            }
            raw
        } else {
            let mut path_map = BTreeMap::new();
            for (node, mark) in &marks {
                let Some(prov) = provenance.get(node) else {
                    continue;
                };
                let Some(result) = result_for(&prov.branch) else {
                    continue;
                };
                snapshot_paths(result, node, *mark, |node, path, kind| {
                    path_map.insert(
                        (node.clone(), path.clone(), kind_rank(kind)),
                        HistoryPath { node, path, kind },
                    );
                });
            }
            path_map.into_values().collect()
        };

        // Base sides of contributing tracks that removed nodes, primary first
        // then the remaining tracks in selection order.
        let mut ordered: Vec<&BranchTrack> = Vec::new();
        if let Some(primary) = selection.primary_track() {
            ordered.push(primary);
        }
        for track in &tracks {
            if selection.primary() != Some(track.branch.as_str()) {
                ordered.push(track);
            }
        }
        let mut removed_sides = Vec::new();
        for track in ordered {
            let Some(result) = result_for(&track.branch) else {
                continue;
            };
            if result.marks.values().any(|mark| *mark == Mark::Removed)
                && !removed_sides.contains(&result.from)
            {
                removed_sides.push(result.from.clone());
            }
        }

        let display_side = selection
            .primary_track()
            .map(|track| track.range().1)
            .unwrap_or(DiffSide::WorkingTree);

        AccumulatedView {
            marks,
            provenance,
            added,
            removed,
            changed,
            edge_marks,
            changed_summaries,
            paths,
            display_side,
            removed_sides,
        }
    }
}
