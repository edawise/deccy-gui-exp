//! The persistent history panel and the graph history lens it drives.
//!
//! [`HistoryView`] owns the panel's presentation state (collapsed or not), the
//! revision listing, the per-branch cursors and the progressive change-layer
//! cache. The pure revision/version logic lives in [`crate::history`]; this
//! module only composes it into the state the graph UI reads.
//!
//! The history lens is deliberately separate from Compare: it needs no
//! [`crate::diff_view::DiffState`] and never retargets an open comparison. A
//! focus change asks for one `parent -> focus` layer, a cached edge answers
//! without a new compute, and a superseded answer is rejected. Temporary
//! reveal paths are composed over the user's base expansion, never written
//! into it.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::rc::Rc;

use crate::diff_engine::{DiffResult, DiffSide, Mark};
use crate::history::{
    compose_range, reveal_for_changes, BranchCursor, CacheStatus, ChangeKind, ChangeLayer,
    Coverage, EdgeKey, HistoryCache, HistoryDag, HistorySelection, LayerCache, NodeVersion,
    RequestId, RevealConfig, RevealResult, RevisionId, VersionState, WorkingTreeKey,
};

/// One row of the listed revision timeline.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct HistoryRow {
    pub revision: String,
    pub parents: Vec<String>,
    pub branch: String,
    pub summary: String,
}

impl HistoryRow {
    /// A row naming `revision`, its `parents`, the `branch` it belongs to and a
    /// one-line `summary`.
    pub fn new(revision: &str, parents: &[&str], branch: &str, summary: &str) -> Self {
        HistoryRow {
            revision: revision.to_string(),
            parents: parents.iter().map(|parent| parent.to_string()).collect(),
            branch: branch.to_string(),
            summary: summary.to_string(),
        }
    }
}

/// What the revision listing has answered so far.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum HistoryListing {
    /// Nothing has been asked yet.
    Idle,
    /// A listing is in flight.
    Loading,
    /// The listed timeline, newest first.
    Ready(Vec<HistoryRow>),
    /// The listing refused; the text is the VCS tool's own refusal.
    Failed(String),
}

/// Which version the history lens is showing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum HistoryScope {
    /// The live working tree, where mutations are allowed.
    WorkingTree,
    /// One historical revision, read-only.
    Revision(RevisionId),
}

impl HistoryScope {
    /// Whether this scope is the live working tree.
    pub fn is_working_tree(&self) -> bool {
        matches!(self, HistoryScope::WorkingTree)
    }
}

/// How much of a range's edges have been answered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RangeCoverage {
    /// Some edge is still missing, so the counts may grow.
    Provisional,
    /// Every edge in the range is cached.
    Final,
}

/// Cached-edge counts for the current range.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct RangeProgress {
    pub answered: usize,
    pub total: usize,
}

impl RangeProgress {
    /// Whether every edge in the range is cached.
    pub fn is_complete(&self) -> bool {
        self.answered >= self.total
    }

    /// The coverage this progress implies.
    pub fn coverage(&self) -> RangeCoverage {
        if self.is_complete() {
            RangeCoverage::Final
        } else {
            RangeCoverage::Provisional
        }
    }
}

/// One node's distinct history versions, fronted by the primary focus version.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct StackInfo {
    pub node: String,
    pub count: usize,
    pub versions: Vec<NodeVersion>,
    pub current: usize,
}

impl StackInfo {
    /// The version on the front card: the primary focus's occurrence.
    pub fn front(&self) -> Option<&NodeVersion> {
        self.versions.get(self.current)
    }

    /// The shared version-stack model the history cards and conflict resolution
    /// both render: one entry per version, fronted by the current one.
    pub fn model(&self) -> VersionStackModel {
        VersionStackModel {
            subject: self.node.clone(),
            entries: self
                .versions
                .iter()
                .map(|version| VersionStackEntry {
                    label: crate::diff_view::short(&version.digest, 8).to_string(),
                    detail: revision_text(&version.origin),
                    digest: version.digest.clone(),
                    absent: false,
                })
                .collect(),
            current: self.current,
        }
    }
}

/// One version in a shared stack: its own label, where it came from, its content
/// identity and whether the VCS reports it absent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct VersionStackEntry {
    pub label: String,
    pub detail: String,
    pub digest: String,
    pub absent: bool,
}

/// The one version-stack model shared by the history cards and conflict
/// resolution. `subject` is the node id for history and the path (or node) for a
/// conflict; `current` is the front entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct VersionStackModel {
    pub subject: String,
    pub entries: Vec<VersionStackEntry>,
    pub current: usize,
}

impl VersionStackModel {
    /// The entry on the front card.
    pub fn front(&self) -> Option<&VersionStackEntry> {
        self.entries.get(self.current)
    }

    /// Whether the stack has no versions at all.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// The display text of a revision: its commit id, or the working-tree name.
fn revision_text(revision: &RevisionId) -> String {
    match revision {
        RevisionId::Commit(id) => id.clone(),
        RevisionId::WorkingTree => "working tree".to_string(),
    }
}

/// The short display text of a revision: an abbreviated commit id, or the full
/// working-tree name (which is not a commit to abbreviate).
fn short_revision_text(revision: &RevisionId) -> String {
    match revision {
        RevisionId::Commit(id) => crate::diff_view::short(id, 8).to_string(),
        RevisionId::WorkingTree => "working tree".to_string(),
    }
}

/// One affected path in the current range: metadata only, never file text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct HistoryPath {
    pub node: String,
    pub path: String,
    pub kind: ChangeKind,
}

/// One version row in the Versions rail.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct HistoryVersionEntry {
    pub branch: String,
    pub revision: RevisionId,
    pub digest: String,
}

/// The Versions rail for one node.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct HistoryVersions {
    pub node: String,
    pub entries: Vec<HistoryVersionEntry>,
    pub selected: Vec<usize>,
}

impl HistoryVersions {
    /// The branch and commit of one entry: `<branch> · <commit>`.
    pub fn entry_label(&self, index: usize) -> Option<String> {
        let entry = self.entries.get(index)?;
        let revision = short_revision_text(&entry.revision);
        if entry.branch.is_empty() {
            Some(revision)
        } else {
            Some(format!("{} · {revision}", entry.branch))
        }
    }

    /// Which change introduced one entry: `introduced in <commit>`.
    pub fn introduced_in(&self, index: usize) -> Option<String> {
        let entry = self.entries.get(index)?;
        Some(format!(
            "introduced in {}",
            short_revision_text(&entry.revision)
        ))
    }
}

/// The persistent history panel's state and the lens state derived from it.
#[derive(Clone, Debug)]
pub(crate) struct HistoryView {
    collapsed: bool,
    follow: bool,
    branch_filter: String,
    branch_picker: bool,
    shows_layers: bool,
    shows_origins: bool,
    listing: HistoryListing,
    dag: HistoryDag,
    selection: HistorySelection,
    cache: HistoryCache,
    pending: Option<RequestId>,
    /// The one generation covering the current range's missing edges, with the
    /// range bounds it was issued for so a repeated seek reuses it and a focus
    /// change supersedes it.
    range_pending: Option<(RequestId, RevisionId, RevisionId)>,
    /// Layers answered under the current range request, by edge. A prefetched
    /// edge outside the range's parent path still belongs to this generation;
    /// the map keeps them deterministic instead of arrival-ordered. The bounds
    /// beside it scope the answers to the range they were requested for, so a
    /// focus change drops their marks even when the new range is fully cached.
    range_answers: BTreeMap<EdgeKey, ChangeLayer>,
    range_answers_bounds: Option<(RevisionId, RevisionId)>,
    /// The edges of the current range generation, so a failure for any other
    /// edge is refused as stale.
    range_edges: Vec<EdgeKey>,
    /// Per-layer failures of the current range generation. Cleared when the
    /// range changes, never overwritten by a stale generation.
    range_errors: BTreeMap<EdgeKey, String>,
    /// The request and cursor bounds that own `range_errors`. A failure belongs
    /// to exactly one range generation, so a late answer or an abandoned range
    /// can neither read nor clear another generation's errors.
    range_errors_owner: Option<(RequestId, Option<RevisionId>, RevisionId)>,
    /// Full answered lens results by edge, kept beside the compact layer cache so a
    /// cached cursor move can restore the marks and model without a recompute.
    lens_results: BTreeMap<EdgeKey, Rc<DiffResult>>,
    /// The working-tree lens results by edge, for the current generation.
    /// Working-tree content is generation- and head-scoped, so a bump drops
    /// these with the cached layers and a different head never reads another
    /// head's answer.
    working_results: BTreeMap<EdgeKey, (WorkingTreeKey, Rc<DiffResult>)>,
}

impl HistoryView {
    /// An expanded panel with nothing selected and no listing yet.
    pub fn new() -> Self {
        HistoryView {
            collapsed: false,
            follow: true,
            branch_filter: String::new(),
            branch_picker: false,
            shows_layers: true,
            shows_origins: true,
            listing: HistoryListing::Idle,
            dag: HistoryDag::new(),
            selection: HistorySelection::new(),
            cache: HistoryCache::new(),
            pending: None,
            range_pending: None,
            range_answers: BTreeMap::new(),
            range_answers_bounds: None,
            range_edges: Vec::new(),
            range_errors: BTreeMap::new(),
            range_errors_owner: None,
            lens_results: BTreeMap::new(),
            working_results: BTreeMap::new(),
        }
    }

    /// Whether the panel is collapsed to its header.
    pub fn is_collapsed(&self) -> bool {
        self.collapsed
    }

    /// Collapse or expand the panel; the focus and cache are untouched.
    pub fn toggle_collapsed(&mut self) {
        self.collapsed = !self.collapsed;
    }

    /// Whether the panel follows the primary cursor.
    pub fn follows(&self) -> bool {
        self.follow
    }

    /// Toggle following the primary cursor.
    pub fn toggle_follow(&mut self) {
        self.follow = !self.follow;
    }

    /// The current listing state.
    pub fn listing(&self) -> &HistoryListing {
        &self.listing
    }

    /// Replace the listing. A ready listing also replaces the timeline DAG; a
    /// failure keeps the last good timeline so focus and the lens stay usable.
    pub fn set_listing(&mut self, listing: HistoryListing) {
        if let HistoryListing::Ready(rows) = &listing {
            let mut dag = HistoryDag::new();
            for row in rows {
                let parents: Vec<&str> = row.parents.iter().map(String::as_str).collect();
                dag.insert(&row.revision, &parents);
            }
            self.dag = dag;
        }
        self.listing = listing;
    }

    /// Select `branch` at `head`; the first selected branch is primary.
    pub fn select_branch(&mut self, branch: &str, head: &str) -> bool {
        let primary = self.selection.primary().map(str::to_string);
        let selected = self.selection.select(branch, head);
        if selected && self.selection.primary() != primary.as_deref() {
            self.clear_range_errors();
        }
        selected
    }

    /// Make an already selected branch primary (and therefore the topology head).
    pub fn set_primary(&mut self, branch: &str) -> bool {
        let primary = self.selection.primary().map(str::to_string);
        let set = self.selection.set_primary(branch);
        if set && self.selection.primary() != primary.as_deref() {
            self.clear_range_errors();
        }
        set
    }

    /// Every branch the panel knows about, the primary/current branch first and
    /// the rest sorted by name.
    pub fn branches(&self) -> Vec<String> {
        let mut names: BTreeSet<String> = BTreeSet::new();
        if let HistoryListing::Ready(rows) = &self.listing {
            for row in rows {
                names.insert(row.branch.clone());
            }
        }
        for branch in self.selected_branches() {
            names.insert(branch.to_string());
        }
        let primary = self.selection.primary().map(str::to_string);
        let mut branches = Vec::with_capacity(names.len());
        if let Some(primary) = &primary {
            if names.contains(primary) {
                branches.push(primary.clone());
            }
        }
        for name in names {
            if Some(&name) != primary.as_ref() {
                branches.push(name);
            }
        }
        branches
    }

    /// The branch filter text.
    pub fn branch_filter(&self) -> &str {
        &self.branch_filter
    }

    /// Set the branch filter. Matching is case-insensitive substring.
    pub fn set_branch_filter(&mut self, filter: &str) {
        self.branch_filter = filter.to_string();
    }

    /// The branches the panel should show: the primary branch is always pinned
    /// first and visible, the rest match the case-insensitive filter.
    pub fn filtered_branches(&self) -> Vec<String> {
        let all = self.branches();
        let filter = self.branch_filter.to_lowercase();
        let primary = self.selection.primary().map(str::to_string);
        let mut filtered = Vec::new();
        if let Some(primary) = &primary {
            if all.iter().any(|branch| branch == primary) {
                filtered.push(primary.clone());
            }
        }
        for branch in all {
            if Some(&branch) == primary.as_ref() {
                continue;
            }
            if filter.is_empty() || branch.to_lowercase().contains(&filter) {
                filtered.push(branch);
            }
        }
        filtered
    }

    /// Whether the branch picker is open.
    pub fn branch_picker_open(&self) -> bool {
        self.branch_picker
    }

    /// Open or close the branch picker.
    pub fn toggle_branch_picker(&mut self) {
        self.branch_picker = !self.branch_picker;
    }

    /// Close the branch picker.
    pub fn close_branch_picker(&mut self) {
        self.branch_picker = false;
    }

    /// Whether layer markers are shown.
    pub fn shows_layers(&self) -> bool {
        self.shows_layers
    }

    /// Toggle layer markers. Presentation only: no state is recomputed.
    pub fn toggle_layers(&mut self) {
        self.shows_layers = !self.shows_layers;
    }

    /// Whether origin/provenance labels are shown.
    pub fn shows_origins(&self) -> bool {
        self.shows_origins
    }

    /// Toggle origin/provenance labels. Presentation only: no state is recomputed.
    pub fn toggle_origins(&mut self) {
        self.shows_origins = !self.shows_origins;
    }

    /// The selected branches, primary first and the rest sorted by name.
    pub fn selected_branches(&self) -> Vec<&str> {
        let mut branches = Vec::new();
        if let Some(primary) = self.selection.primary() {
            branches.push(primary);
        }
        branches.extend(self.selection.secondary());
        branches
    }

    /// The branch cursors.
    pub fn selection(&self) -> &HistorySelection {
        &self.selection
    }

    /// The primary cursor's focus, the working tree by default.
    pub fn focus(&self) -> RevisionId {
        self.primary_cursor()
            .map(|cursor| cursor.focus().clone())
            .unwrap_or(RevisionId::WorkingTree)
    }

    /// Which version the lens is showing.
    pub fn scope(&self) -> HistoryScope {
        match self.focus() {
            RevisionId::WorkingTree => HistoryScope::WorkingTree,
            revision => HistoryScope::Revision(revision),
        }
    }

    /// Whether mutating actions are allowed: only on the working tree.
    pub fn allows_mutation(&self) -> bool {
        self.scope().is_working_tree()
    }

    fn primary_cursor(&self) -> Option<&BranchCursor> {
        self.selection
            .primary()
            .and_then(|branch| self.selection.cursor(branch))
    }

    fn primary_cursor_mut(&mut self) -> Option<&mut BranchCursor> {
        let branch = self.selection.primary()?.to_string();
        self.selection.cursor_mut(&branch)
    }

    /// The cursor bounds that identify the current range: anchor (if any) and focus.
    fn range_scope(&self) -> Option<(Option<RevisionId>, RevisionId)> {
        let cursor = self.primary_cursor()?;
        Some((cursor.anchor().cloned(), cursor.focus().clone()))
    }

    /// Whether the recorded failures still describe the current range. A range
    /// change without a new request (a fully cached focus move, or clearing the
    /// anchor) must not keep forcing provisional coverage.
    fn range_errors_visible(&self) -> bool {
        if self.range_errors.is_empty() {
            return true;
        }
        match (&self.range_errors_owner, self.range_scope()) {
            (Some((_, anchor, focus)), Some((current_anchor, current_focus))) => {
                *anchor == current_anchor && *focus == current_focus
            }
            _ => false,
        }
    }

    /// Drop failures that belong to a range generation we are leaving.
    fn clear_range_errors(&mut self) {
        self.range_errors.clear();
        self.range_errors_owner = None;
        self.range_edges.clear();
    }

    /// Focus `revision` on `branch`'s cursor; false when the branch is not selected.
    pub fn focus_revision(&mut self, branch: &str, revision: &str) -> bool {
        let primary = self.selection.primary() == Some(branch);
        match self.selection.cursor_mut(branch) {
            Some(cursor) => {
                cursor.focus_commit(revision);
                if primary {
                    self.clear_range_errors();
                }
                true
            }
            None => false,
        }
    }

    /// Return `branch`'s cursor to the working tree; false when it is not selected.
    pub fn focus_working_tree(&mut self, branch: &str) -> bool {
        let primary = self.selection.primary() == Some(branch);
        match self.selection.cursor_mut(branch) {
            Some(cursor) => {
                cursor.focus_working_tree();
                if primary {
                    self.clear_range_errors();
                }
                true
            }
            None => false,
        }
    }

    /// Anchor `branch`'s range at `anchor`.
    pub fn set_anchor(&mut self, branch: &str, anchor: RevisionId) -> bool {
        let primary = self.selection.primary() == Some(branch);
        match self.selection.cursor_mut(branch) {
            Some(cursor) => {
                cursor.set_anchor(anchor);
                if primary {
                    self.clear_range_errors();
                }
                true
            }
            None => false,
        }
    }

    /// Drop `branch`'s range anchor.
    pub fn clear_anchor(&mut self, branch: &str) -> bool {
        let primary = self.selection.primary() == Some(branch);
        match self.selection.cursor_mut(branch) {
            Some(cursor) => {
                cursor.clear_anchor();
                if primary {
                    self.clear_range_errors();
                }
                true
            }
            None => false,
        }
    }

    /// The timeline DAG of the last successful listing.
    pub fn dag(&self) -> HistoryDag {
        self.dag.clone()
    }

    /// The comparison the focus asks for: anchor (or first parent) -> focus, or
    /// head -> working tree. A root focus with no anchor has no base.
    pub fn lens_request(&self, dag: &HistoryDag) -> Option<(RevisionId, RevisionId)> {
        let cursor = self.primary_cursor()?;
        let focus = cursor.focus().clone();
        if let Some(anchor) = cursor.anchor() {
            return Some((anchor.clone(), focus));
        }
        match &focus {
            RevisionId::WorkingTree => {
                Some((RevisionId::commit(cursor.head()), RevisionId::WorkingTree))
            }
            RevisionId::Commit(revision) => dag
                .parents(revision)
                .and_then(|parents| parents.first())
                .map(|parent| (RevisionId::commit(parent), focus.clone())),
        }
    }

    /// The edges the current focus needs: one edge from the lens base to the focus.
    pub fn lens_edges(&self, dag: &HistoryDag) -> Vec<EdgeKey> {
        match self.lens_request(dag) {
            Some((from, to)) if from != to => vec![EdgeKey::new(from, to)],
            _ => Vec::new(),
        }
    }

    /// The lens edges without a cached answer yet.
    pub fn pending_edges(&self, dag: &HistoryDag) -> Vec<EdgeKey> {
        self.cache.missing(&self.lens_edges(dag))
    }

    /// Start one compute for the current focus when an edge is missing. A cache
    /// hit starts nothing, so re-selecting a computed focus is free.
    pub fn request_for_focus(&mut self, dag: &HistoryDag) -> Option<RequestId> {
        let pending = self.pending_edges(dag);
        if pending.is_empty() {
            self.pending = None;
            return None;
        }
        let request = self.cache.request();
        self.pending = Some(request);
        Some(request)
    }

    /// The `(anchor, focus]` edges, nearest focus first. Without an anchor this
    /// is the focus' own single edge (parent -> focus, or head -> working tree).
    pub fn range_edges(&self, dag: &HistoryDag) -> Vec<EdgeKey> {
        let Some(cursor) = self.primary_cursor() else {
            return Vec::new();
        };
        let Some(anchor) = cursor.anchor() else {
            return self.lens_edges(dag);
        };
        match (anchor, cursor.focus()) {
            (RevisionId::Commit(base), RevisionId::Commit(tip)) if base != tip => {
                edges_in_range(dag, &base, tip)
            }
            (_, RevisionId::WorkingTree) => self.lens_edges(dag),
            _ => Vec::new(),
        }
    }

    /// How many range edges are cached out of how many the range needs.
    pub fn range_progress(&self, dag: &HistoryDag) -> RangeProgress {
        let edges = self.range_edges(dag);
        RangeProgress {
            answered: edges
                .iter()
                .filter(|edge| self.cached_layer(edge).is_some())
                .count(),
            total: edges.len(),
        }
    }

    /// Whether the range is fully cached. A partial range stays provisional,
    /// and so does a range with a failed layer: its counts are not final.
    pub fn range_coverage(&self, dag: &HistoryDag) -> RangeCoverage {
        if !self.range_errors_visible() {
            return self.range_progress(dag).coverage();
        }
        if !self.range_errors.is_empty() {
            return RangeCoverage::Provisional;
        }
        self.range_progress(dag).coverage()
    }

    /// Record a failed edge of the current range generation. False when the
    /// request or edge is stale; a new range generation clears old errors.
    pub fn record_layer_failure(
        &mut self,
        request: RequestId,
        edge: EdgeKey,
        message: &str,
    ) -> bool {
        if !self.cache.is_current(request) || !self.range_edges.contains(&edge) {
            return false;
        }
        let Some((anchor, focus)) = self.range_scope() else {
            return false;
        };
        // A failure from an abandoned range never joins the current one.
        if !self.range_errors_visible() {
            self.clear_range_errors();
        }
        self.range_errors_owner = Some((request, anchor, focus));
        self.range_errors.insert(edge, message.to_string());
        true
    }

    /// The failure recorded for one edge of the current range, if any.
    pub fn layer_error(&self, edge: &EdgeKey) -> Option<&str> {
        if !self.range_errors_visible() {
            return None;
        }
        self.range_errors.get(edge).map(String::as_str)
    }

    /// Every failure recorded for the current range.
    pub fn range_errors(&self) -> BTreeMap<EdgeKey, String> {
        if self.range_errors_visible() {
            self.range_errors.clone()
        } else {
            BTreeMap::new()
        }
    }

    /// Compose the current range from cached layers in DAG order, independent of
    /// the order in which the answers arrived.
    pub fn range_state(&self, dag: &HistoryDag) -> VersionState {
        let edges = self.range_edges(dag);
        if edges.is_empty() {
            return VersionState::new();
        }
        match self.range_bounds(dag) {
            Some((RevisionId::Commit(base), RevisionId::Commit(tip))) => {
                let mut layers = LayerCache::new();
                for edge in &edges {
                    if let Some(layer) = self.cached_layer(edge) {
                        layers.insert(layer.clone());
                    }
                }
                compose_range(dag, &layers, &base, &tip)
            }
            _ => {
                // A working-tree range has no described tip, so compose its
                // answered layers oldest first instead.
                let mut state = VersionState::new();
                for edge in edges.iter().rev() {
                    if let Some(layer) = self.cached_layer(edge) {
                        state.apply(layer);
                    }
                }
                state
            }
        }
    }

    /// Change marks over the current range, by node id, with the nearest edge's
    /// fact winning.
    ///
    /// The range edges are walked farthest-first so an edge nearer the focus
    /// paints last. That mirrors [`compose_range`]'s first-parent preference and
    /// makes the marks depend only on the DAG, never on the order answers
    /// happened to arrive in.
    pub fn range_marks(&self, dag: &HistoryDag) -> BTreeMap<String, ChangeKind> {
        let mut marks = BTreeMap::new();
        // Prefetched answers outside the range's parent path are the least
        // authoritative, so paint them first, in edge order (never arrival order).
        // Answers requested for another range are superseded and never paint,
        // even when the current range is fully cached and starts no generation.
        if self.range_answers_bounds == self.range_bounds(dag) {
            for layer in self.range_answers.values() {
                for node in layer.affected().keys() {
                    if let Some(kind) = layer.fact(node) {
                        marks.insert(node.clone(), kind);
                    }
                }
            }
        }
        // Then walk the range edges farthest-first so an edge nearer the focus
        // paints last. That mirrors [`compose_range`]'s first-parent preference
        // and makes the marks depend only on the DAG.
        for edge in self.range_edges(dag).iter().rev() {
            let Some(layer) = self.cached_layer(edge) else {
                continue;
            };
            for node in layer.affected().keys() {
                if let Some(kind) = layer.fact(node) {
                    marks.insert(node.clone(), kind);
                }
            }
        }
        marks
    }

    /// Every affected path in the range as metadata (node, path, kind). Text
    /// bytes are never read or stored here.
    pub fn range_paths(&self, dag: &HistoryDag) -> Vec<HistoryPath> {
        let mut paths: BTreeMap<String, HistoryPath> = BTreeMap::new();
        for edge in self.range_edges(dag).iter().rev() {
            let Some(layer) = self.cached_layer(edge) else {
                continue;
            };
            for (node, path) in layer.affected() {
                let Some(kind) = layer.fact(&node) else {
                    continue;
                };
                paths.insert(
                    path.clone(),
                    HistoryPath {
                        node,
                        path,
                        kind,
                    },
                );
            }
        }
        paths.into_values().collect()
    }

    /// The primary range plus every secondary cursor's own versions. Secondary
    /// cursors are applied first so the primary focus version is the current one.
    pub fn contributed_state(&self, dag: &HistoryDag) -> VersionState {
        let mut state = VersionState::new();
        let mut branches: Vec<String> = self
            .selection
            .secondary()
            .into_iter()
            .map(str::to_string)
            .collect();
        if let Some(primary) = self.selection.primary() {
            branches.push(primary.to_string());
        }
        for branch in branches {
            for edge in self.contribution_edges(dag, &branch).iter().rev() {
                if let Some(layer) = self.cached_layer(edge) {
                    state.apply(layer);
                }
            }
        }
        state
    }

    /// One node's distinct versions, fronted by the primary focus version.
    pub fn stack_info(&self, dag: &HistoryDag, node: &str) -> Option<StackInfo> {
        let state = self.contributed_state(dag);
        let stack = state.stack(node)?;
        let versions = stack.versions().to_vec();
        let current = state
            .latest(node)
            .and_then(|latest| versions.iter().position(|version| version == latest))
            .unwrap_or(0);
        Some(StackInfo {
            node: node.to_string(),
            count: versions.len(),
            versions,
            current,
        })
    }

    /// `<branch> · <change> · <position>/<total>` in listed order.
    pub fn breadcrumb(&self, _dag: &HistoryDag) -> String {
        let branch = self
            .selection
            .primary()
            .unwrap_or("")
            .to_string();
        let change = match self.focus() {
            RevisionId::Commit(id) => id,
            RevisionId::WorkingTree => "working tree".to_string(),
        };
        let revisions: Vec<String> = match &self.listing {
            HistoryListing::Ready(rows) => rows.iter().map(|row| row.revision.clone()).collect(),
            _ => Vec::new(),
        };
        let total = revisions.len();
        let position = revisions
            .iter()
            .position(|revision| revision == &change)
            .map_or(0, |index| index + 1);
        format!(
            "{branch} · {} · {position}/{total}",
            crate::diff_view::short(&change, 8)
        )
    }

    /// One generation for every missing edge of the current range. A repeated
    /// seek within the same range reuses the pending generation; a focus change
    /// asks for a new one, so an older answer is stale.
    pub fn request_for_range(&mut self, dag: &HistoryDag) -> Option<RequestId> {
        let edges = self.range_edges(dag);
        let bounds = self.range_bounds(dag);
        // A new range generation owns new errors: a failure from the previous
        // range must never paint the new one, even when it needs no compute.
        if bounds != self.range_answers_bounds {
            self.range_errors.clear();
            self.range_errors_owner = None;
            self.range_edges = edges.clone();
        }
        if self.cache.missing(&edges).is_empty() {
            self.range_pending = None;
            self.range_answers_bounds = bounds;
            return None;
        }
        if let (Some((request, base, tip)), Some((wanted_base, wanted_tip))) =
            (self.range_pending.as_ref(), bounds.as_ref())
        {
            if base == wanted_base && tip == wanted_tip && self.cache.is_current(*request) {
                return Some(*request);
            }
        }
        let request = self.cache.request();
        self.range_answers.clear();
        self.range_answers_bounds = bounds.clone();
        self.range_edges = edges;
        if let Some((base, tip)) = bounds {
            self.range_pending = Some((request, base, tip));
        } else {
            self.range_pending = None;
        }
        Some(request)
    }

    /// The bounds of the current range: the anchor (or first parent/head) and
    /// the focus.
    fn range_bounds(&self, dag: &HistoryDag) -> Option<(RevisionId, RevisionId)> {
        let cursor = self.primary_cursor()?;
        let focus = cursor.focus().clone();
        if let Some(anchor) = cursor.anchor() {
            return Some((anchor.clone(), focus));
        }
        match focus {
            RevisionId::Commit(revision) => dag
                .parents(&revision)
                .and_then(|parents| parents.first())
                .map(|parent| (RevisionId::commit(parent), RevisionId::Commit(revision))),
            RevisionId::WorkingTree => {
                Some((RevisionId::commit(cursor.head()), RevisionId::WorkingTree))
            }
        }
    }

    /// The edges one branch cursor contributes: its range when anchored, its
    /// own parent edge otherwise.
    fn contribution_edges(&self, dag: &HistoryDag, branch: &str) -> Vec<EdgeKey> {
        let Some(cursor) = self.selection.cursor(branch) else {
            return Vec::new();
        };
        if let Some(anchor) = cursor.anchor() {
            return match (anchor, cursor.focus()) {
                (RevisionId::Commit(base), RevisionId::Commit(tip)) if base != tip => {
                    edges_in_range(dag, &base, tip)
                }
                (_, RevisionId::WorkingTree) => vec![EdgeKey::new(
                    RevisionId::commit(cursor.head()),
                    RevisionId::WorkingTree,
                )],
                _ => Vec::new(),
            };
        }
        match cursor.focus() {
            RevisionId::Commit(revision) => dag
                .parents(revision)
                .and_then(|parents| parents.first())
                .map(|parent| {
                    vec![EdgeKey::new(RevisionId::commit(parent), cursor.focus().clone())]
                })
                .unwrap_or_default(),
            RevisionId::WorkingTree => vec![EdgeKey::new(
                RevisionId::commit(cursor.head()),
                RevisionId::WorkingTree,
            )],
        }
    }

    /// Apply one answer. A superseded request is [`CacheStatus::Stale`] and its
    /// layer is never cached.
    pub fn apply_answer(&mut self, request: RequestId, layer: ChangeLayer) -> CacheStatus {
        let edge = layer.edge().clone();
        let status = self.cache.apply(request, layer.clone(), Coverage::Final);
        if status != CacheStatus::Stale {
            self.pending = None;
        }
        // Only an answer the cache accepted (or upgraded) may paint. A refused
        // conflicting final describes content the cached final already
        // contradicts, so it must never replace the cached marks or result.
        if matches!(
            status,
            CacheStatus::Inserted
                | CacheStatus::Upgraded
                | CacheStatus::Replaced
                | CacheStatus::Unchanged
        ) {
            // A successful answer retires the failure it retried. Only the
            // request that owns the error generation may do so: a stale or
            // conflicting answer leaves another generation's error alone.
            if let Some((owner, anchor, focus)) = self.range_errors_owner.clone() {
                if owner == request
                    && self.range_scope() == Some((anchor, focus))
                    && self.cache.is_current(request)
                {
                    self.range_errors.remove(&edge);
                    if self.range_errors.is_empty() {
                        self.range_errors_owner = None;
                    }
                }
            }
            if self
                .range_pending
                .as_ref()
                .is_some_and(|(pending, _, _)| *pending == request)
            {
                self.range_answers.insert(edge.clone(), layer.clone());
            }
            // A layer alone still answers the lens' marks; a full result stored by
            // the view is richer and is never replaced by this projection.
            self.lens_results
                .entry(edge)
                .or_insert_with(|| Rc::new(result_from_layer(&layer)));
        }
        status
    }

    /// The answered lens result cached for `edge`, if any. A layer cached without a
    /// full result is projected into one so a cache hit always paints its marks.
    pub fn cached_lens_result(&self, edge: &EdgeKey) -> Option<Rc<DiffResult>> {
        self.lens_results.get(edge).cloned().or_else(|| {
            self.cache
                .layer(edge)
                .map(|layer| Rc::new(result_from_layer(layer)))
        })
    }

    /// Keep one full answered lens result under its edge. The compact layer cache is
    /// unchanged; this is the model/marks half a cache hit restores.
    pub fn store_lens_result(&mut self, edge: EdgeKey, result: Rc<DiffResult>) {
        self.lens_results.insert(edge, result);
    }

    /// The current working-tree generation key.
    pub fn working_key(&self) -> WorkingTreeKey {
        self.cache.working_key()
    }

    /// Invalidate working-tree content and return the next generation key.
    pub fn bump_working(&mut self) -> WorkingTreeKey {
        self.working_results.clear();
        self.cache.bump_working()
    }

    /// Cache a working-tree layer for `key`; an old generation is refused. The
    /// layer is stored under its own edge, so another head cannot read it.
    pub fn set_working_layer(&mut self, key: WorkingTreeKey, layer: ChangeLayer) -> bool {
        self.cache.set_working_tree(key, layer)
    }

    /// The working-tree layer for `key` and `edge`, if both are current.
    pub fn working_layer(
        &self,
        key: WorkingTreeKey,
        edge: &EdgeKey,
    ) -> Option<&ChangeLayer> {
        self.cache.working_tree_for(key, edge)
    }

    /// Cache a full working-tree lens result for `key` and `edge`; an old
    /// generation is refused and another head's result is never overwritten.
    pub fn set_working_result(
        &mut self,
        key: WorkingTreeKey,
        edge: EdgeKey,
        result: Rc<DiffResult>,
    ) -> bool {
        if key != self.cache.working_key() {
            return false;
        }
        self.working_results.insert(edge, (key, result));
        true
    }

    /// The answered working-tree lens result for `key` and `edge`, projected
    /// from its cached layer when only the compact answer was kept.
    pub fn working_cached_result(
        &self,
        key: WorkingTreeKey,
        edge: &EdgeKey,
    ) -> Option<Rc<DiffResult>> {
        if key != self.cache.working_key() {
            return None;
        }
        self.working_results
            .get(edge)
            .filter(|(stored, _)| *stored == key)
            .map(|(_, result)| result.clone())
            .or_else(|| {
                self.cache
                    .working_tree_for(key, edge)
                    .map(|layer| Rc::new(result_from_layer(layer)))
            })
    }

    /// The cached layer for one edge, if any. Working-tree content is read from
    /// its current generation and edge rather than the immutable revision cache.
    pub fn cached_layer(&self, edge: &EdgeKey) -> Option<&ChangeLayer> {
        if edge.child().is_working_tree() {
            self.cache
                .working_tree_for(self.cache.working_key(), edge)
        } else {
            self.cache.layer(edge)
        }
    }

    /// Change marks for the current focus, by node id.
    pub fn lens_marks(&self, dag: &HistoryDag) -> BTreeMap<String, ChangeKind> {
        let mut marks = BTreeMap::new();
        for edge in self.lens_edges(dag) {
            let Some(layer) = self.cached_layer(&edge) else {
                continue;
            };
            for node in layer.affected().keys() {
                if let Some(kind) = layer.fact(node) {
                    marks.insert(node.clone(), kind);
                }
            }
        }
        marks
    }

    /// Step the focus to the previous revision in `revisions` (oldest first).
    pub fn previous_change(&mut self, revisions: &[String]) -> Option<RevisionId> {
        let next = match self.focus() {
            RevisionId::WorkingTree => revisions.last().cloned(),
            RevisionId::Commit(revision) => revisions
                .iter()
                .position(|candidate| candidate == &revision)
                .and_then(|index| index.checked_sub(1))
                .and_then(|index| revisions.get(index).cloned()),
        }?;
        self.primary_cursor_mut()?.focus_commit(&next);
        Some(RevisionId::commit(&next))
    }

    /// Step the focus to the next revision in `revisions` (oldest first).
    pub fn next_change(&mut self, revisions: &[String]) -> Option<RevisionId> {
        let next = match self.focus() {
            RevisionId::WorkingTree => None,
            RevisionId::Commit(revision) => revisions
                .iter()
                .position(|candidate| candidate == &revision)
                .and_then(|index| revisions.get(index + 1).cloned()),
        }?;
        self.primary_cursor_mut()?.focus_commit(&next);
        Some(RevisionId::commit(&next))
    }

    /// Compose the temporary reveal for the current focus over `base`.
    pub fn reveal(
        &self,
        dag: &HistoryDag,
        base: &BTreeSet<String>,
        config: RevealConfig,
    ) -> RevealResult {
        let mut changed = BTreeSet::new();
        for edge in self.range_edges(dag) {
            let Some(layer) = self.cached_layer(&edge) else {
                continue;
            };
            if layer.affected().is_empty() {
                continue;
            }
            if let RevisionId::Commit(revision) = edge.child() {
                changed.insert(revision.clone());
            }
        }
        reveal_for_changes(dag, base, &changed, config)
    }
}

/// Every edge in `(base, tip]`, nearest the tip first, visited breadth first
/// along parent links so a merge's own incoming edges come before its ancestry.
fn edges_in_range(dag: &HistoryDag, base: &str, tip: &str) -> Vec<EdgeKey> {
    let included: BTreeSet<String> = dag.range_revisions(base, tip).into_iter().collect();
    if included.is_empty() {
        return Vec::new();
    }
    let mut edges = Vec::new();
    let mut seen_edges = BTreeSet::new();
    let mut visited = BTreeSet::new();
    let mut queue = VecDeque::from([tip.to_string()]);
    while let Some(revision) = queue.pop_front() {
        if !visited.insert(revision.clone()) {
            continue;
        }
        for parent in dag.parents(&revision).unwrap_or(&[]) {
            if parent != base && !included.contains(parent) {
                continue;
            }
            let edge = EdgeKey::new(RevisionId::commit(parent), RevisionId::commit(&revision));
            if seen_edges.insert(edge.clone()) {
                edges.push(edge);
            }
            if included.contains(parent) && !visited.contains(parent) {
                queue.push_back(parent.clone());
            }
        }
    }
    edges
}

/// The diff side naming one history revision.
fn revision_side(revision: &RevisionId) -> DiffSide {
    match revision {
        RevisionId::Commit(id) => DiffSide::Revision(id.clone()),
        RevisionId::WorkingTree => DiffSide::WorkingTree,
    }
}

/// An empty `GraphDiff`, for a lens result reconstructed from a layer alone.
fn empty_graph_diff() -> deccy::diff::GraphDiff {
    deccy::diff::GraphDiff {
        added: Vec::new(),
        removed: Vec::new(),
        changed: Vec::new(),
        unchanged: 0,
        impact: deccy::diff::Impact {
            stale: Vec::new(),
            dangling: Vec::new(),
            collisions: Vec::new(),
            cycles: Vec::new(),
            orphans: Vec::new(),
        },
    }
}

/// Project a compact change layer into the lens result shape: the marks it
/// records, with empty snapshots because a layer carries no model of either side.
fn result_from_layer(layer: &ChangeLayer) -> DiffResult {
    let marks = layer
        .affected()
        .keys()
        .filter_map(|node| {
            let mark = match layer.fact(node)? {
                ChangeKind::Added => Mark::Added,
                ChangeKind::Removed => Mark::Removed,
                ChangeKind::Changed => Mark::Changed,
            };
            Some((node.clone(), mark))
        })
        .collect();
    DiffResult {
        from: revision_side(layer.edge().parent()),
        to: revision_side(layer.edge().child()),
        graph: empty_graph_diff(),
        from_snapshot: deccy::diff::Snapshot::default(),
        to_snapshot: deccy::diff::Snapshot::default(),
        marks,
    }
}

// ---------------------------------------------------------------------------
// Rendering
// ---------------------------------------------------------------------------

use gpui::base::TestSupportExt as _;
use gpui::component::button::{Button, ButtonVariants as _};
use gpui::component::input::Input as TextInput;
use gpui::component::label::Label;
use gpui::component::{Selectable as _, Sizable as _};
use gpui::prelude::*;
use gpui::{div, px};

use crate::theme;
use crate::view::AppView;

/// The persistent, collapsible history panel: branch cursors, the revision
/// listing, a working-tree entry and the scope/read-only badge.
pub(crate) fn render_history_panel(
    view: &mut AppView,
    cx: &mut gpui::Context<AppView>,
) -> gpui::AnyElement {
    let collapsed = view.history.is_collapsed();
    let listing = view.history.listing().clone();
    let selected_branches: Vec<String> = view
        .history
        .selected_branches()
        .into_iter()
        .map(str::to_string)
        .collect();
    let focus = view.history.focus();
    let scope = view.history.scope();
    let allows = view.history.allows_mutation();
    let follows = view.history.follows();
    let dag = view.history.dag();
    let breadcrumb = view.history.breadcrumb(&dag);
    let progress = view.history.range_progress(&dag);
    let coverage = view.history.range_coverage(&dag);
    let range_errors = view.history.range_errors();
    let shows_layers = view.history.shows_layers();
    let shows_origins = view.history.shows_origins();
    let branch_filter = view.history.branch_filter().to_string();
    let branch_picker = view.history.branch_picker_open();
    let affected_paths = view.history_paths();
    let versions = view.history_versions().cloned();
    let anchored = view
        .history
        .selection()
        .primary()
        .and_then(|branch| view.history.selection().cursor(branch))
        .and_then(|cursor| cursor.anchor())
        .is_some();

    // Every head the listing names, selected or not: a branch button must be
    // usable before its branch has ever been selected.
    let mut heads: std::collections::BTreeMap<String, String> = std::collections::BTreeMap::new();
    if let HistoryListing::Ready(rows) = &listing {
        for row in rows {
            heads
                .entry(row.branch.clone())
                .or_insert_with(|| row.revision.clone());
        }
    }
    for branch in &selected_branches {
        if let Some(cursor) = view.history.selection().cursor(branch) {
            heads
                .entry(branch.clone())
                .or_insert_with(|| cursor.head().to_string());
        }
    }
    let branches: Vec<String> = view.history.filtered_branches();

    let header = div()
        .id("history-panel-header")
        .test_support()
        .flex()
        .items_center()
        .gap_1()
        .child(
            Button::new("history-collapse")
                .label(if collapsed {
                    "▸ history"
                } else {
                    "▾ history"
                })
                .tooltip("Collapse or expand the history panel")
                .ghost()
                .small()
                .on_click(cx.listener(|view, _, _, cx| view.toggle_history_panel(cx))),
        )
        .child(
            Label::new("History")
                .id("history-title")
                .text_size(px(theme::TEXT_SMALL))
                .text_color(*theme::MUTED),
        );

    let mut body = div().flex().flex_col().gap_1();
    if !collapsed {
        let scope_text = match &scope {
            HistoryScope::WorkingTree => "scope: working tree · writable".to_string(),
            HistoryScope::Revision(revision) => format!(
                "scope: {} · read-only",
                match revision {
                    crate::history::RevisionId::Commit(id) => id.as_str(),
                    crate::history::RevisionId::WorkingTree => "working tree",
                }
            ),
        };
        body = body.child(
            Label::new(scope_text)
                .id("history-scope")
                .text_size(px(theme::TEXT_SMALL))
                .text_color(if allows { *theme::OK } else { *theme::WARN }),
        );
        body = body.child(
            Label::new(breadcrumb)
                .id("history-breadcrumb")
                .text_size(px(theme::TEXT_SMALL))
                .text_color(*theme::TEXT),
        );
        body = body.child(
            Label::new(match coverage {
                RangeCoverage::Final => "range: final".to_string(),
                RangeCoverage::Provisional => format!(
                    "range: provisional {}/{}",
                    progress.answered, progress.total
                ),
            })
            .id("history-range-status")
            .text_size(px(theme::TEXT_SMALL))
            .text_color(match coverage {
                RangeCoverage::Final => *theme::OK,
                RangeCoverage::Provisional => *theme::MUTED,
            }),
        );
        for (error_index, (edge, message)) in range_errors.iter().enumerate() {
            body = body.child(
                Label::new(format!(
                    "{} → {}: {message}",
                    crate::diff_view::short(&revision_text(edge.parent()), 8),
                    crate::diff_view::short(&revision_text(edge.child()), 8),
                ))
                .id(("history-layer-error", error_index))
                .text_size(px(theme::TEXT_SMALL))
                .text_color(*theme::DANGER),
            );
        }
        body = body.child(
            Button::new("history-working-tree")
                .label("working tree")
                .tooltip("Show the working tree")
                .ghost()
                .outline()
                .small()
                .selected(scope.is_working_tree())
                .on_click(cx.listener(|view, _, _, cx| view.focus_history_working_tree(cx))),
        );
        body = body.child(
            div()
                .flex()
                .items_center()
                .gap_1()
                .child(
                    Button::new("history-previous")
                        .label("‹ change")
                        .tooltip("Focus the previous listed change")
                        .ghost()
                        .small()
                        .on_click(cx.listener(|view, _, _, cx| view.history_previous_change(cx))),
                )
                .child(
                    Button::new("history-next")
                        .label("change ›")
                        .tooltip("Focus the next listed change")
                        .ghost()
                        .small()
                        .on_click(cx.listener(|view, _, _, cx| view.history_next_change(cx))),
                )
                .child(
                    Button::new("history-anchor")
                        .label(if anchored { "unpin anchor" } else { "pin anchor" })
                        .tooltip("Pin or clear the base anchor of the history range")
                        .ghost()
                        .small()
                        .on_click(cx.listener(|view, _, _, cx| view.toggle_history_anchor(cx))),
                )
                .child(
                    Button::new("history-follow")
                        .label(if follows { "follow: on" } else { "follow: off" })
                        .tooltip("Toggle following the primary history cursor")
                        .ghost()
                        .small()
                        .on_click(cx.listener(|view, _, _, cx| view.toggle_history_follow(cx))),
                )
                .child(
                    Button::new("history-layers")
                        .label(if shows_layers { "layers: on" } else { "layers: off" })
                        .tooltip("Show or hide layer markers (presentation only)")
                        .ghost()
                        .small()
                        .on_click(cx.listener(|view, _, _, cx| view.toggle_history_layers(cx))),
                )
                .child(
                    Button::new("history-origins")
                        .label(if shows_origins { "origins: on" } else { "origins: off" })
                        .tooltip("Show or hide origin labels (presentation only)")
                        .ghost()
                        .small()
                        .on_click(cx.listener(|view, _, _, cx| view.toggle_history_origins(cx))),
                ),
        );
        if branch_picker {
            body = body.child(TextInput::new(&view.branch_filter_input));
        }
        if !branch_filter.is_empty() {
            body = body.child(
                Button::new("history-branch-filter-clear")
                    .label(format!("filter: {branch_filter} ✕"))
                    .tooltip("Clear the branch filter and show every branch")
                    .ghost()
                    .small()
                    .on_click(cx.listener(|view, _, window, cx| {
                        view.clear_history_branch_filter(window, cx);
                    })),
            );
        }
        if !allows {
            body = body.child(
                Button::new("history-back-to-working-tree")
                    .label("back to working tree")
                    .tooltip("Leave the historical focus and restore mutations")
                    .ghost()
                    .outline()
                    .small()
                    .on_click(cx.listener(|view, _, _, cx| view.focus_history_working_tree(cx))),
            );
        }
        for branch in &branches {
            let head = heads.get(branch).cloned().unwrap_or_default();
            let selected = selected_branches.iter().any(|name| name == branch);
            let label = if head.is_empty() {
                format!("branch {branch}")
            } else {
                format!("branch {branch} @ {}", crate::diff_view::short(&head, 8))
            };
            let branch = branch.clone();
            body = body.child(
                Button::new(format!("history-branch:{branch}"))
                    .label(label)
                    .tooltip("Select this branch in the history timeline (or promote it)")
                    .ghost()
                    .outline()
                    .small()
                    .selected(selected)
                    .on_click(cx.listener(move |view, _, _, cx| {
                        if view.history.selection().is_selected(&branch) {
                            view.history_mut().set_primary(&branch);
                            view.apply_history_focus(cx);
                        } else {
                            view.select_history_branch(&branch, &head, cx);
                        }
                    })),
            );
        }
        if shows_layers && !affected_paths.is_empty() {
            body = body.child(
                Label::new("changed paths")
                    .id("history-paths-title")
                    .text_size(px(theme::TEXT_SMALL))
                    .text_color(*theme::MUTED),
            );
            for entry in &affected_paths {
                let path = entry.path.clone();
                let label = format!(
                    "{} · {} · {}",
                    entry.path,
                    entry.node,
                    match entry.kind {
                        ChangeKind::Added => "added",
                        ChangeKind::Removed => "removed",
                        ChangeKind::Changed => "changed",
                    }
                );
                body = body.child(
                    Button::new(format!("history-path:{}", entry.path))
                        .label(label)
                        .tooltip("Select this node and open its text diff")
                        .ghost()
                        .small()
                        .on_click(cx.listener(move |view, _, _, cx| {
                            view.select_history_path(&path, cx);
                        })),
                );
            }
        }
        if let Some(rail) = &versions {
            body = body.child(
                Label::new(format!("versions · {}", rail.node))
                    .id("history-versions-title")
                    .text_size(px(theme::TEXT_SMALL))
                    .text_color(*theme::MUTED),
            );
            for (index, entry) in rail.entries.iter().enumerate() {
                let selected = rail.selected.contains(&index);
                let label = rail.entry_label(index).unwrap_or_else(|| {
                    let revision = revision_text(&entry.revision);
                    format!(
                        "{} · {} · {}",
                        entry.branch,
                        crate::diff_view::short(&revision, 8),
                        crate::diff_view::short(&entry.digest, 8)
                    )
                });
                body = body.child(
                    Button::new(format!("history-version:{index}"))
                        .label(label)
                        .tooltip("Select this version (read-only)")
                        .ghost()
                        .small()
                        .selected(selected)
                        .on_click(cx.listener(move |view, _, _, cx| {
                            view.select_history_version(index, cx);
                        })),
                );
                if shows_origins {
                    if let Some(origin) = rail.introduced_in(index) {
                        body = body.child(
                            Label::new(origin)
                                .id(("history-version-origin", index))
                                .text_size(px(theme::TEXT_SMALL))
                                .text_color(*theme::MUTED),
                        );
                    }
                }
                if view.can_compare_history_version_with_focus(index) {
                    body = body.child(
                        Button::new(format!("history-version-compare:{index}"))
                            .label("compare with focus")
                            .tooltip("Open Compare with this version and the history focus")
                            .ghost()
                            .outline()
                            .small()
                            .on_click(cx.listener(move |view, _, _, cx| {
                                view.compare_history_version_with_focus(index, cx);
                            })),
                    );
                }
            }
            if rail.entries.len() >= 2 {
                body = body.child(
                    Button::new("history-compare-versions")
                        .label("compare first two")
                        .tooltip("Open an explicit Compare of the first two versions")
                        .ghost()
                        .outline()
                        .small()
                        .on_click(cx.listener(|view, _, _, cx| {
                            view.compare_history_versions(0, 1, cx);
                        })),
                );
            }
        }
        match &listing {
            HistoryListing::Idle => {
                body = body.child(
                    Label::new("no history listed yet")
                        .text_size(px(theme::TEXT_SMALL))
                        .text_color(*theme::MUTED),
                );
            }
            HistoryListing::Loading => {
                body = body.child(
                    Label::new("listing revisions…")
                        .id("history-listing-pending")
                        .text_size(px(theme::TEXT_SMALL))
                        .text_color(*theme::MUTED),
                );
            }
            HistoryListing::Failed(error) => {
                body = body.child(
                    Label::new(error.clone())
                        .id("history-listing-error")
                        .text_size(px(theme::TEXT_SMALL))
                        .text_color(*theme::DANGER),
                );
            }
            HistoryListing::Ready(rows) => {
                if rows.is_empty() {
                    body = body.child(
                        Label::new("no revisions")
                            .text_size(px(theme::TEXT_SMALL))
                            .text_color(*theme::MUTED),
                    );
                }
                for row in rows {
                    let revision = row.revision.clone();
                    let branch = row.branch.clone();
                    let head = heads.get(&branch).cloned().unwrap_or_else(|| revision.clone());
                    let focused = match &focus {
                        crate::history::RevisionId::Commit(id) => id == &row.revision,
                        crate::history::RevisionId::WorkingTree => false,
                    };
                    body = body.child(
                        Button::new(format!("history-row:{revision}"))
                            .label(format!(
                                "{} · {}",
                                crate::diff_view::short(&revision, 8),
                                row.summary
                            ))
                            .tooltip(format!("Focus {} on {}", row.summary, branch))
                            .ghost()
                            .small()
                            .selected(focused)
                            .on_click(cx.listener(move |view, _, _, cx| {
                                if !view.history.selection().is_selected(&branch) {
                                    view.select_history_branch(&branch, &head, cx);
                                }
                                view.focus_history_revision(&branch, &revision, cx);
                            })),
                    );
                }
            }
        }
    }

    div()
        .id("history-panel")
        .test_support()
        .flex()
        .flex_col()
        .gap_2()
        .pt_2()
        .px_2()
        .size_full()
        .bg(*theme::PANEL)
        .child(header)
        .child(body)
        .into_any_element()
}

/// The always-visible history summary in the status bar: it keeps the panel's
/// existence, scope and read-only state on screen while the full panel is not
/// mounted in the left slot.
pub(crate) fn render_history_strip(view: &AppView) -> gpui::AnyElement {
    let scope = view.history.scope();
    let text = match &scope {
        HistoryScope::WorkingTree => "history · working tree".to_string(),
        HistoryScope::Revision(revision) => format!(
            "history · {} · read-only",
            match revision {
                crate::history::RevisionId::Commit(id) => id.as_str(),
                crate::history::RevisionId::WorkingTree => "working tree",
            }
        ),
    };
    div()
        .id("history-strip")
        .test_support()
        .flex()
        .items_center()
        .gap_1()
        .child(
            Label::new(text)
                .id("history-strip-label")
                .text_size(px(theme::TEXT_SMALL))
                .text_color(if scope.is_working_tree() {
                    *theme::MUTED
                } else {
                    *theme::WARN
                }),
        )
        .into_any_element()
}
