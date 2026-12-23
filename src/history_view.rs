//! The persistent history panel and the graph history lens it drives.
//!
//! [`HistoryView`] owns the panel's presentation state (collapsed or not), the
//! revision listing, the per-branch cursors and the progressive change-layer
//! cache. The pure revision/version logic lives in [`crate::history`]; this
//! module only composes it into the state the graph UI reads.
//!
//! The history lens is deliberately separate from Compare: it needs no
//! the Compare state (`DiffState`) and never retargets an open comparison. A
//! focus change asks for one `parent -> focus` layer, a cached edge answers
//! without a new compute, and a superseded answer is rejected. Temporary
//! reveal paths are composed over the user's base expansion, never written
//! into it.

use std::cell::RefCell;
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
                    label: short(&version.digest, 8).to_string(),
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
        RevisionId::Commit(id) => short(id, 8).to_string(),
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

/// Lazily computed DAG-dependent derived values, valid for one derived revision
/// and the content fingerprint of any DAG passed from outside the view.
#[derive(Clone, Debug, Default)]
struct DagMemo {
    rev: Option<u64>,
    foreign_fingerprint: Option<u64>,
    range_edges: Option<Rc<Vec<EdgeKey>>>,
    range_progress: Option<RangeProgress>,
    range_coverage: Option<RangeCoverage>,
    range_state: Option<Rc<VersionState>>,
    range_marks: Option<Rc<BTreeMap<String, ChangeKind>>>,
    range_paths: Option<Rc<Vec<HistoryPath>>>,
    contributed: Option<Rc<VersionState>>,
    stack_infos: BTreeMap<String, Option<StackInfo>>,
    stack_counts: Option<Rc<BTreeMap<String, usize>>>,
    lens_marks: Option<Rc<BTreeMap<String, ChangeKind>>>,
}

/// Lazily computed derived values keyed by an internal revision bumped on every
/// mutation that can affect history reads (listing, layers, cursors, filter,
/// working-tree key).
#[derive(Clone, Debug, Default)]
struct DerivedMemo {
    rev: Option<u64>,
    dag: DagMemo,
    breadcrumb: Option<String>,
    branches: Option<Rc<Vec<String>>>,
    filtered_branches: Option<Rc<Vec<String>>>,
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
    dag: Rc<HistoryDag>,
    /// Bumped whenever anything affecting a derived read changes.
    derived_rev: u64,
    derived: RefCell<DerivedMemo>,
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
            dag: Rc::new(HistoryDag::new()),
            derived_rev: 0,
            derived: RefCell::new(DerivedMemo::default()),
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
            self.dag = Rc::new(dag);
        }
        self.listing = listing;
        self.bump_derived();
    }

    fn bump_derived(&mut self) {
        self.derived_rev = self.derived_rev.wrapping_add(1);
    }

    fn sync_memo(&self) {
        let rev = self.derived_rev;
        let mut memo = self.derived.borrow_mut();
        if memo.rev != Some(rev) {
            *memo = DerivedMemo {
                rev: Some(rev),
                ..DerivedMemo::default()
            };
        }
    }

    fn sync_dag_memo(&self, dag: &HistoryDag) {
        let rev = self.derived_rev;
        // The view's own DAG is immutable between derived-revision bumps. A DAG
        // passed from outside may be mutated in place at the same address, so
        // key it by its content fingerprint instead of its pointer.
        let foreign_fingerprint = if std::ptr::eq(dag, self.dag.as_ref()) {
            None
        } else {
            Some(dag.fingerprint())
        };
        let mut memo = self.derived.borrow_mut();
        if memo.rev != Some(rev) {
            *memo = DerivedMemo {
                rev: Some(rev),
                ..DerivedMemo::default()
            };
        }
        if memo.dag.rev != Some(rev) || memo.dag.foreign_fingerprint != foreign_fingerprint {
            memo.dag = DagMemo {
                rev: Some(rev),
                foreign_fingerprint,
                ..DagMemo::default()
            };
        }
    }

    /// Select `branch` at `head`; the first selected branch is primary.
    pub fn select_branch(&mut self, branch: &str, head: &str) -> bool {
        let primary = self.selection.primary().map(str::to_string);
        let selected = self.selection.select(branch, head);
        if selected && self.selection.primary() != primary.as_deref() {
            self.clear_range_errors();
        }
        if selected {
            self.bump_derived();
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
        if set {
            self.bump_derived();
        }
        set
    }

    /// Every branch the panel knows about, the primary/current branch first and
    /// the rest sorted by name.
    pub fn branches(&self) -> Rc<Vec<String>> {
        self.sync_memo();
        if let Some(cached) = self.derived.borrow().branches.clone() {
            return cached;
        }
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
        let value = Rc::new(branches);
        self.derived.borrow_mut().branches = Some(value.clone());
        value
    }

    /// The branch filter text.
    pub fn branch_filter(&self) -> &str {
        &self.branch_filter
    }

    /// Set the branch filter. Matching is case-insensitive substring.
    pub fn set_branch_filter(&mut self, filter: &str) {
        if self.branch_filter != filter {
            self.branch_filter = filter.to_string();
            self.bump_derived();
        }
    }

    /// The branches the panel should show: the primary branch is always pinned
    /// first and visible, the rest match the case-insensitive filter.
    pub fn filtered_branches(&self) -> Rc<Vec<String>> {
        self.sync_memo();
        if let Some(cached) = self.derived.borrow().filtered_branches.clone() {
            return cached;
        }
        let all = self.branches();
        let filter = self.branch_filter.to_lowercase();
        let primary = self.selection.primary().map(str::to_string);
        let mut filtered = Vec::new();
        if let Some(primary) = &primary {
            if all.iter().any(|branch| branch == primary) {
                filtered.push(primary.clone());
            }
        }
        for branch in all.iter() {
            if Some(branch) == primary.as_ref() {
                continue;
            }
            if filter.is_empty() || branch.to_lowercase().contains(&filter) {
                filtered.push(branch.clone());
            }
        }
        let value = Rc::new(filtered);
        self.derived
            .borrow_mut()
            .filtered_branches = Some(value.clone());
        value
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
        self.bump_derived();
    }

    /// Focus `revision` on `branch`'s cursor; false when the branch is not selected.
    pub fn focus_revision(&mut self, branch: &str, revision: &str) -> bool {
        let primary = self.selection.primary() == Some(branch);
        let changed = match self.selection.cursor_mut(branch) {
            Some(cursor) => {
                cursor.focus_commit(revision);
                if primary {
                    self.clear_range_errors();
                }
                true
            }
            None => false,
        };
        if changed {
            self.bump_derived();
        }
        changed
    }

    /// Return `branch`'s cursor to the working tree; false when it is not selected.
    pub fn focus_working_tree(&mut self, branch: &str) -> bool {
        let primary = self.selection.primary() == Some(branch);
        let changed = match self.selection.cursor_mut(branch) {
            Some(cursor) => {
                cursor.focus_working_tree();
                if primary {
                    self.clear_range_errors();
                }
                true
            }
            None => false,
        };
        if changed {
            self.bump_derived();
        }
        changed
    }

    /// Anchor `branch`'s range at `anchor`.
    pub fn set_anchor(&mut self, branch: &str, anchor: RevisionId) -> bool {
        let primary = self.selection.primary() == Some(branch);
        let changed = match self.selection.cursor_mut(branch) {
            Some(cursor) => {
                cursor.set_anchor(anchor);
                if primary {
                    self.clear_range_errors();
                }
                true
            }
            None => false,
        };
        if changed {
            self.bump_derived();
        }
        changed
    }

    /// Drop `branch`'s range anchor.
    pub fn clear_anchor(&mut self, branch: &str) -> bool {
        let primary = self.selection.primary() == Some(branch);
        let changed = match self.selection.cursor_mut(branch) {
            Some(cursor) => {
                cursor.clear_anchor();
                if primary {
                    self.clear_range_errors();
                }
                true
            }
            None => false,
        };
        if changed {
            self.bump_derived();
        }
        changed
    }

    /// The timeline DAG of the last successful listing.
    pub fn dag(&self) -> Rc<HistoryDag> {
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
            // `pending` only tracks in-flight work; it is not an input to any
            // DAG-derived memo, so clearing it need not invalidate them.
            self.pending = None;
            return None;
        }
        let request = self.cache.request();
        if self.pending != Some(request) {
            self.pending = Some(request);
        }
        Some(request)
    }

    /// The `(anchor, focus]` edges, nearest focus first. Without an anchor this
    /// is the focus' own single edge (parent -> focus, or head -> working tree).
    pub fn range_edges(&self, dag: &HistoryDag) -> Rc<Vec<EdgeKey>> {
        self.sync_dag_memo(dag);
        if let Some(cached) = self.derived.borrow().dag.range_edges.clone() {
            return cached;
        }
        let value = Rc::new(self.range_edges_uncached(dag));
        self.derived.borrow_mut().dag.range_edges = Some(value.clone());
        value
    }

    fn range_edges_uncached(&self, dag: &HistoryDag) -> Vec<EdgeKey> {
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
        self.sync_dag_memo(dag);
        if let Some(cached) = self.derived.borrow().dag.range_progress {
            return cached;
        }
        let edges = self.range_edges(dag);
        let value = RangeProgress {
            answered: edges
                .iter()
                .filter(|edge| self.cached_layer(edge).is_some())
                .count(),
            total: edges.len(),
        };
        self.derived.borrow_mut().dag.range_progress = Some(value);
        value
    }

    /// Whether the range is fully cached. A partial range stays provisional,
    /// and so does a range with a failed layer: its counts are not final.
    pub fn range_coverage(&self, dag: &HistoryDag) -> RangeCoverage {
        self.sync_dag_memo(dag);
        if let Some(cached) = self.derived.borrow().dag.range_coverage {
            return cached;
        }
        let value = if !self.range_errors_visible() {
            self.range_progress(dag).coverage()
        } else if !self.range_errors.is_empty() {
            RangeCoverage::Provisional
        } else {
            self.range_progress(dag).coverage()
        };
        self.derived.borrow_mut().dag.range_coverage = Some(value);
        value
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
        self.bump_derived();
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
    pub fn range_state(&self, dag: &HistoryDag) -> Rc<VersionState> {
        self.sync_dag_memo(dag);
        if let Some(cached) = self.derived.borrow().dag.range_state.clone() {
            return cached;
        }
        let value = Rc::new(self.range_state_uncached(dag));
        self.derived.borrow_mut().dag.range_state = Some(value.clone());
        value
    }

    fn range_state_uncached(&self, dag: &HistoryDag) -> VersionState {
        let edges = self.range_edges(dag);
        if edges.is_empty() {
            return VersionState::new();
        }
        match self.range_bounds(dag) {
            Some((RevisionId::Commit(base), RevisionId::Commit(tip))) => {
                let mut layers = LayerCache::new();
                for edge in edges.iter() {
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
    pub fn range_marks(&self, dag: &HistoryDag) -> Rc<BTreeMap<String, ChangeKind>> {
        self.sync_dag_memo(dag);
        if let Some(cached) = self.derived.borrow().dag.range_marks.clone() {
            return cached;
        }
        let value = Rc::new(self.range_marks_uncached(dag));
        self.derived.borrow_mut().dag.range_marks = Some(value.clone());
        value
    }

    fn range_marks_uncached(&self, dag: &HistoryDag) -> BTreeMap<String, ChangeKind> {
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
    pub fn range_paths(&self, dag: &HistoryDag) -> Rc<Vec<HistoryPath>> {
        self.sync_dag_memo(dag);
        if let Some(cached) = self.derived.borrow().dag.range_paths.clone() {
            return cached;
        }
        let value = Rc::new(self.range_paths_uncached(dag));
        self.derived.borrow_mut().dag.range_paths = Some(value.clone());
        value
    }

    fn range_paths_uncached(&self, dag: &HistoryDag) -> Vec<HistoryPath> {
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
    pub fn contributed_state(&self, dag: &HistoryDag) -> Rc<VersionState> {
        self.sync_dag_memo(dag);
        if let Some(cached) = self.derived.borrow().dag.contributed.clone() {
            return cached;
        }
        let value = Rc::new(self.contributed_state_uncached(dag));
        self.derived.borrow_mut().dag.contributed = Some(value.clone());
        value
    }

    fn contributed_state_uncached(&self, dag: &HistoryDag) -> VersionState {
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
        self.sync_dag_memo(dag);
        if let Some(cached) = self.derived.borrow().dag.stack_infos.get(node) {
            return cached.clone();
        }
        let value = {
            let state = self.contributed_state(dag);
            match state.stack(node) {
                Some(stack) => {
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
                None => None,
            }
        };
        self.derived
            .borrow_mut()
            .dag
            .stack_infos
            .insert(node.to_string(), value.clone());
        value
    }

    /// Stack counts for every present node in the contributed state.
    pub fn stack_counts(&self, dag: &HistoryDag) -> Rc<BTreeMap<String, usize>> {
        self.sync_dag_memo(dag);
        if let Some(cached) = self.derived.borrow().dag.stack_counts.clone() {
            return cached;
        }
        let state = self.contributed_state(dag);
        let value: Rc<BTreeMap<String, usize>> = Rc::new(
            state
                .stacks()
                .map(|stack| (stack.node().to_string(), stack.len()))
                .collect(),
        );
        self.derived.borrow_mut().dag.stack_counts = Some(value.clone());
        value
    }

    /// `<branch> · <change> · <position>/<total>` in listed order.
    pub fn breadcrumb(&self, _dag: &HistoryDag) -> String {
        self.sync_memo();
        if let Some(cached) = self.derived.borrow().breadcrumb.clone() {
            return cached;
        }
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
        let value = format!("{branch} · {} · {position}/{total}", short(&change, 8));
        self.derived.borrow_mut().breadcrumb = Some(value.clone());
        value
    }

    /// One generation for every missing edge of the current range. A repeated
    /// seek within the same range reuses the pending generation; a focus change
    /// asks for a new one, so an older answer is stale.
    pub fn request_for_range(&mut self, dag: &HistoryDag) -> Option<RequestId> {
        self.bump_derived();
        let edges = self.range_edges(dag);
        let bounds = self.range_bounds(dag);
        // A new range generation owns new errors: a failure from the previous
        // range must never paint the new one, even when it needs no compute.
        if bounds != self.range_answers_bounds {
            self.range_errors.clear();
            self.range_errors_owner = None;
            self.range_edges = (*edges).clone();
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
        self.range_edges = (*edges).clone();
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
            self.bump_derived();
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
    /// unchanged; this is the model/marks half a cache hit restores. Derived
    /// memos read the layer cache, never `lens_results`, so storing this result
    /// does not invalidate them.
    pub fn store_lens_result(&mut self, edge: EdgeKey, result: Rc<DiffResult>) {
        let unchanged = self
            .lens_results
            .get(&edge)
            .is_some_and(|existing| Rc::ptr_eq(existing, &result));
        if !unchanged {
            self.lens_results.insert(edge, result);
        }
    }

    /// The current working-tree generation key.
    pub fn working_key(&self) -> WorkingTreeKey {
        self.cache.working_key()
    }

    /// Invalidate working-tree content and return the next generation key.
    pub fn bump_working(&mut self) -> WorkingTreeKey {
        self.working_results.clear();
        let key = self.cache.bump_working();
        self.bump_derived();
        key
    }

    /// Cache a working-tree layer for `key`; an old generation is refused. The
    /// layer is stored under its own edge, so another head cannot read it.
    pub fn set_working_layer(&mut self, key: WorkingTreeKey, layer: ChangeLayer) -> bool {
        let accepted = self.cache.set_working_tree(key, layer);
        if accepted {
            self.bump_derived();
        }
        accepted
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
    /// Derived memos read the working-tree layer cache, not this result map.
    pub fn set_working_result(
        &mut self,
        key: WorkingTreeKey,
        edge: EdgeKey,
        result: Rc<DiffResult>,
    ) -> bool {
        if key != self.cache.working_key() {
            return false;
        }
        let unchanged = self
            .working_results
            .get(&edge)
            .is_some_and(|(stored, existing)| *stored == key && Rc::ptr_eq(existing, &result));
        if !unchanged {
            self.working_results.insert(edge, (key, result));
        }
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
    pub fn lens_marks(&self, dag: &HistoryDag) -> Rc<BTreeMap<String, ChangeKind>> {
        self.sync_dag_memo(dag);
        if let Some(cached) = self.derived.borrow().dag.lens_marks.clone() {
            return cached;
        }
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
        let value = Rc::new(marks);
        self.derived.borrow_mut().dag.lens_marks = Some(value.clone());
        value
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
        // Stepping is a primary focus change: drop the old range generation's
        // failures and invalidate every DAG-derived cache.
        self.clear_range_errors();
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
        self.clear_range_errors();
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
        for edge in self.range_edges(dag).iter() {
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


/// The first `len` characters of `text`, used for abbreviated revision labels.
pub(crate) fn short(text: &str, len: usize) -> &str {
    match text.char_indices().nth(len) {
        Some((index, _)) => &text[..index],
        None => text,
    }
}

// ---------------------------------------------------------------------------
// Mapping revision listings into panel rows
// ---------------------------------------------------------------------------

/// Project a listed timeline into panel rows, naming each row with a real ref.
pub(crate) fn history_rows(
    entries: &[crate::revisions::HistoryEntry],
    refs: &[crate::revisions::HistoryRef],
) -> Vec<HistoryRow> {
    let mut by_revision: BTreeMap<&str, Vec<&crate::revisions::HistoryRef>> = BTreeMap::new();
    for named in refs {
        by_revision
            .entry(named.revision.as_str())
            .or_default()
            .push(named);
    }
    let mut inherited: BTreeMap<String, String> = BTreeMap::new();
    let mut rows = Vec::new();
    for entry in entries {
        let own = by_revision.get(entry.revision.as_str()).and_then(|names| {
            if entry.working_copy {
                names
                    .iter()
                    .find(|named| named.current)
                    .or_else(|| names.first())
            } else {
                names.first()
            }
        });
        let branch = own
            .map(|named| named.name.clone())
            .or_else(|| inherited.get(&entry.revision).cloned())
            .unwrap_or_else(|| {
                if entry.working_copy {
                    "working tree".to_string()
                } else {
                    "detached".to_string()
                }
            });
        for parent in &entry.parents {
            inherited
                .entry(parent.clone())
                .or_insert_with(|| branch.clone());
        }
        let parents: Vec<&str> = entry.parents.iter().map(String::as_str).collect();
        rows.push(HistoryRow::new(
            &entry.revision,
            &parents,
            &branch,
            &entry.description,
        ));
    }
    rows
}


/// The pure history revision behind one diff side.
pub(crate) fn revision_from_side(side: &DiffSide) -> RevisionId {
    match side {
        DiffSide::Revision(id) => RevisionId::commit(id),
        DiffSide::WorkingTree => RevisionId::WorkingTree,
    }
}

/// The diff side naming one history revision.
pub(crate) fn side_from_revision(revision: &RevisionId) -> DiffSide {
    match revision {
        RevisionId::Commit(id) => DiffSide::Revision(id.clone()),
        RevisionId::WorkingTree => DiffSide::WorkingTree,
    }
}

/// Fold one answered comparison into a cache layer for `edge`.
pub(crate) fn layer_from_result(edge: &EdgeKey, result: &DiffResult) -> ChangeLayer {
    let mut layer = ChangeLayer::new(edge.clone(), edge.child().clone());
    for (node, mark) in &result.marks {
        let kind = match mark {
            Mark::Added => ChangeKind::Added,
            Mark::Removed => ChangeKind::Removed,
            Mark::Changed => ChangeKind::Changed,
        };
        let side = result
            .to_snapshot
            .node(node)
            .or_else(|| result.from_snapshot.node(node));
        let digest = result
            .to_snapshot
            .node(node)
            .map(|entry| entry.digest.clone())
            .unwrap_or_default();
        let path = side
            .and_then(|entry| {
                entry
                    .node
                    .record
                    .claims
                    .keys()
                    .next()
                    .cloned()
                    .or_else(|| entry.node.record.rationale.clone())
            })
            .unwrap_or_default();
        layer.record(node, kind, &digest, &path);
    }
    layer
}
