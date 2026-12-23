//! Background plumbing for the Rune shell.
//!
//! This module is the one place that knows how the UI talks to work that does
//! not run on the UI thread:
//!
//! - the notify watcher feeds a `std::sync::mpsc` channel; `poll` coalesces a
//!   burst into one debounced reload through [`crate::watch::ReloadState`];
//! - store loads run on Rune's worker pool through [`Latest`], so a slow disk
//!   or a large store never blocks a frame;
//! - `deccy` CLI actions run on plain worker threads and deliver [`Run`]s back
//!   through a second channel;
//! - each worker wakes the UI with the [`Waker`] Rune hands to `setup`.
//!
//! Everything here is plain data and std plumbing: no Rune element is built in
//! this module.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::mpsc::{Receiver, Sender};

use rune::{Latest, Tx, Waker};

use crate::actions::{self, Action, Run};
use crate::agent_run::{AgentEvent, AgentSession};
use crate::agent_ui::{self, AgentStatus};
use crate::app_state::{AppState, DrawerTab, TextDiffStatus, TextDiffView};
use crate::diff_engine::{self, DiffRequest, DiffResult, DiffSide, TextDiff, MAX_TEXT_BYTES};
use crate::history::{EdgeKey, RequestId};
use crate::history_view::{history_rows, layer_from_result, side_from_revision, HistoryListing};
use crate::model::Model;
use crate::revisions::{self, HistoryEntry, HistoryRef};
use crate::watch::{self, Watcher};

/// The waker Rune hands to `AppSpec::setup`; cloneable and `Send + Sync`.
pub(crate) type AppWaker = Waker;

/// The transaction type handlers and `poll` receive.
pub(crate) type AppTx = Tx;

/// One finished background load, tagged with the generation it was asked for.
pub(crate) struct ReloadResult {
    pub(crate) generation: u64,
    pub(crate) result: Result<Model, String>,
}

/// Latest-wins slot for background store loads.
pub(crate) type ReloadLatest = Latest<ReloadResult>;

/// The revision history listed for diff mode.
pub(crate) struct HistoryResult {
    pub(crate) generation: u64,
    pub(crate) entries: Result<Vec<HistoryEntry>, String>,
}

/// The resolved default `from` side of a fresh diff session.
pub(crate) struct DefaultFromResult {
    pub(crate) generation: u64,
    pub(crate) from: DiffSide,
}

/// One answered graph comparison.
pub(crate) struct DiffComputeResult {
    pub(crate) generation: u64,
    pub(crate) result: Result<DiffResult, String>,
}

/// One answered file-level text diff for the centre viewer.
pub(crate) struct DiffTextResult {
    pub(crate) generation: u64,
    /// True when this answer belongs to the history lens' text map.
    pub(crate) history: bool,
    pub(crate) node: String,
    pub(crate) path: String,
    pub(crate) title: String,
    pub(crate) from: DiffSide,
    pub(crate) to: DiffSide,
    pub(crate) status: TextDiffStatus,
}

/// One loaded conflict document.
pub(crate) struct ConflictLoadResult {
    pub(crate) generation: u64,
    pub(crate) path: String,
    pub(crate) result: Result<crate::conflicts::ConflictDocument, String>,
}

/// One finished conflict resolution.
pub(crate) struct ConflictResolveResult {
    pub(crate) path: String,
    pub(crate) outcome: Result<crate::conflicts::ResolveOutcome, crate::conflicts::ResolveFailure>,
}

pub(crate) type HistoryLatest = Latest<HistoryResult>;
pub(crate) type DefaultFromLatest = Latest<DefaultFromResult>;
pub(crate) type DiffComputeLatest = Latest<DiffComputeResult>;
pub(crate) type DiffTextLatest = Latest<DiffTextResult>;
pub(crate) type ConflictLoadLatest = Latest<ConflictLoadResult>;

/// One listing of revisions and named refs for the persistent history panel.
pub(crate) struct HistoryListResult {
    pub(crate) generation: u64,
    pub(crate) entries: Result<Vec<HistoryEntry>, String>,
    pub(crate) refs: Vec<HistoryRef>,
}

/// One answered history lens comparison.
pub(crate) struct HistoryLensResult {
    pub(crate) generation: u64,
    pub(crate) result: Result<DiffResult, String>,
}

/// One answered edge of an anchored history range.
pub(crate) struct HistoryRangeAnswer {
    pub(crate) request: RequestId,
    pub(crate) edge: EdgeKey,
    pub(crate) result: Result<DiffResult, String>,
}

pub(crate) type HistoryListLatest = Latest<HistoryListResult>;
pub(crate) type HistoryLensLatest = Latest<HistoryLensResult>;
pub(crate) type ConflictResolveLatest = Latest<ConflictResolveResult>;

/// One background range answer for a selected branch's replay track.
pub(crate) struct ReplayRangeAnswer {
    pub(crate) branch: String,
    pub(crate) from: DiffSide,
    pub(crate) to: DiffSide,
    pub(crate) result: Result<DiffResult, String>,
}

/// One accumulated-diff background job's answers.
pub(crate) struct AccumulatedResult {
    pub(crate) generation: u64,
    pub(crate) answers: Vec<ReplayRangeAnswer>,
}

pub(crate) type AccumulatedLatest = Latest<AccumulatedResult>;

/// Cache key for immutable revision snapshots and generation-scoped working
/// tree snapshots.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct SnapshotCacheKey {
    kind: u8,
    id: String,
    generation: u64,
}

#[derive(Default)]
pub(crate) struct ReplaySnapshotCache {
    entries: BTreeMap<SnapshotCacheKey, deccy::diff::Snapshot>,
}

impl ReplaySnapshotCache {
    fn key(side: &DiffSide, working_generation: u64) -> SnapshotCacheKey {
        match side {
            DiffSide::WorkingTree => SnapshotCacheKey {
                kind: 0,
                id: String::new(),
                generation: working_generation,
            },
            DiffSide::Revision(revision) => SnapshotCacheKey {
                kind: 1,
                id: revision.clone(),
                generation: 0,
            },
        }
    }

    fn insert(&mut self, key: SnapshotCacheKey, snapshot: deccy::diff::Snapshot) {
        if self.entries.len() >= 128 && !self.entries.contains_key(&key) {
            if let Some(first) = self.entries.keys().next().cloned() {
                self.entries.remove(&first);
            }
        }
        self.entries.insert(key, snapshot);
    }
}

pub(crate) type SharedReplaySnapshots =
    std::sync::Arc<std::sync::Mutex<ReplaySnapshotCache>>;

/// One background agent spawn: the process handle, or the OS error.
pub(crate) struct AgentStartResult {
    /// The literal command template recorded when the run starts.
    pub(crate) command: String,
    pub(crate) session: Result<AgentSession, String>,
}

pub(crate) type AgentStartLatest = Latest<AgentStartResult>;

/// Load the store at `root`, or explain why there is nothing to load.
pub(crate) fn load_store(root: &std::path::Path) -> Result<Model, String> {
    if !root.join(".deccy").is_dir() {
        return Err(format!("no deccy store at {}", root.display()));
    }
    Model::load(root).map_err(|error| error.to_string())
}

/// `AppSpec::setup`: remember the waker and start watching the store.
pub(crate) fn setup(state: &mut AppState, waker: Waker) {
    // `Latest` wakes `poll` through this waker when a background load lands.
    state.reload_latest.set_waker(waker.clone());
    state.diff_history_latest.set_waker(waker.clone());
    state.diff_default_latest.set_waker(waker.clone());
    state.diff_compute_latest.set_waker(waker.clone());
    state.diff_text_latest.set_waker(waker.clone());
    state.history_list_latest.set_waker(waker.clone());
    state.history_lens_latest.set_waker(waker.clone());
    state.accumulated_latest.set_waker(waker.clone());
    state.conflict_load_latest.set_waker(waker.clone());
    state.conflict_resolve_latest.set_waker(waker.clone());
    state.agent_start_latest.set_waker(waker.clone());
    state.waker = Some(waker);
    start_watcher(state);
    if matches!(state.history.listing(), HistoryListing::Idle) {
        start_history_listing(state);
    }
}

/// Watch `.deccy/nodes` and `.deccy/rationale` once the store exists.
///
/// A watcher that the platform refuses is reported as a toast rather than a
/// panic: a missing watch is a degraded convenience, not a broken app.
pub(crate) fn start_watcher(state: &mut AppState) {
    if state.watcher.is_some() || state.watch_rx.is_some() {
        return;
    }
    if !state.root.join(".deccy").is_dir() {
        return;
    }
    let (tx, rx) = std::sync::mpsc::channel();
    let waker = state.waker.clone();
    // The watcher callback must both queue the event and wake an idle UI: the
    // channel alone is only drained when a frame already runs.
    let notify = move || {
        let _ = tx.send(());
        if let Some(waker) = &waker {
            waker();
        }
    };
    match watch::spawn_with(&state.root, notify) {
        Ok(watcher) => {
            state.watcher = Some(watcher);
            state.watch_rx = Some(rx);
        }
        Err(error) => {
            state.panels.toast = Some(format!("watch failed: {error}"));
        }
    }
}

/// Drain a channel without holding a borrow of `state` across the drain.
fn drain_watch(rx: Option<&Receiver<()>>) -> bool {
    let Some(rx) = rx else { return false };
    let mut any = false;
    while rx.try_recv().is_ok() {
        any = true;
    }
    any
}

fn drain_runs(rx: Option<&Receiver<Run>>) -> Vec<Run> {
    let Some(rx) = rx else { return Vec::new() };
    let mut runs = Vec::new();
    while let Ok(run) = rx.try_recv() {
        runs.push(run);
    }
    runs
}

/// The `PATH` every VCS lookup uses, exactly like `Model::load`.
fn path_var() -> std::ffi::OsString {
    std::env::var_os("PATH").unwrap_or_default()
}

// ---------------------------------------------------------------------------
// History panel jobs
// ---------------------------------------------------------------------------

/// List the repository's revisions and named refs for the history panel.
pub(crate) fn start_history_listing(state: &mut AppState) {
    let backend = state
        .model
        .as_ref()
        .map(|model| model.vcs)
        .unwrap_or(deccy::vcs::Backend::None);
    let root = state.root.clone();
    let path = path_var();
    state.history_list_generation += 1;
    let generation = state.history_list_generation;
    state.history.set_listing(HistoryListing::Loading);
    let work = move |generation| {
        let entries = revisions::list(backend, &root, &path, usize::MAX);
        let refs = revisions::list_refs(backend, &root, &path).unwrap_or_default();
        HistoryListResult {
            generation,
            entries,
            refs,
        }
    };
    if state.waker.is_some() {
        state.history_list_latest.request(generation, work);
    } else {
        let answer = work(generation);
        apply_history_listing(state, answer);
    }
}

fn apply_history_listing(state: &mut AppState, answer: HistoryListResult) {
    if answer.generation != state.history_list_generation {
        return;
    }
    match answer.entries {
        Ok(entries) => {
            let rows = history_rows(&entries, &answer.refs);
            state
                .history
                .set_listing(HistoryListing::Ready(rows));
            state.install_history_listing(entries, answer.refs);
            state.reconcile_replay_selection();
            state.replay_changed();
        }
        Err(error) => {
            state.history.set_listing(HistoryListing::Failed(error));
            state.clear_history_listing();
            state.reconcile_replay_selection();
            state.replay_changed();
        }
    }
}

fn snapshot_key(side: &DiffSide, working_generation: u64) -> SnapshotCacheKey {
    ReplaySnapshotCache::key(side, working_generation)
}

fn load_snapshot_cached(
    root: &std::path::Path,
    path: &std::ffi::OsStr,
    side: &DiffSide,
    working_generation: u64,
    cache: &SharedReplaySnapshots,
) -> Result<deccy::diff::Snapshot, String> {
    let key = snapshot_key(side, working_generation);
    if let Some(found) = cache
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .entries
        .get(&key)
        .cloned()
    {
        return Ok(found);
    }
    let loaded = diff_engine::load_snapshot(root, path, side).map_err(|error| error.to_string())?;
    cache
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .insert(key, loaded.clone());
    Ok(loaded)
}

fn compute_range_cached(
    root: &std::path::Path,
    path: &std::ffi::OsStr,
    from: &DiffSide,
    to: &DiffSide,
    working_generation: u64,
    cache: &SharedReplaySnapshots,
) -> Result<DiffResult, String> {
    let from_snapshot = load_snapshot_cached(root, path, from, working_generation, cache)?;
    let to_snapshot = load_snapshot_cached(root, path, to, working_generation, cache)?;
    Ok(diff_engine::from_snapshots(
        from.clone(),
        to.clone(),
        &from_snapshot,
        &to_snapshot,
    ))
}

/// Compute every missing selected-branch replay range off the UI thread.
pub(crate) fn start_accumulated(state: &mut AppState) {
    state.accumulated_generation = state.accumulated_generation.wrapping_add(1);
    let generation = state.accumulated_generation;
    let tracks: Vec<(String, DiffSide, DiffSide)> = state
        .replay
        .merge_order()
        .into_iter()
        .map(|track| {
            let (from, to) = track.range();
            (track.branch.clone(), from, to)
        })
        .collect();
    let missing: Vec<(String, DiffSide, DiffSide)> = tracks
        .into_iter()
        .filter(|(branch, from, to)| {
            !state
                .replay_results
                .get(branch)
                .is_some_and(|map| map.contains_key(&(from.clone(), to.clone())))
        })
        .collect();
    if missing.is_empty() {
        state.accumulated_latest.cancel();
        return;
    }
    let root = state.root.clone();
    let path = path_var();
    let working_generation = state.applied_generation;
    let cache = state.replay_snapshots.clone();
    let work = move |generation| {
        let answers = missing
            .into_iter()
            .map(|(branch, from, to)| {
                let result = compute_range_cached(
                    &root,
                    &path,
                    &from,
                    &to,
                    working_generation,
                    &cache,
                );
                ReplayRangeAnswer {
                    branch,
                    from,
                    to,
                    result,
                }
            })
            .collect();
        AccumulatedResult {
            generation,
            answers,
        }
    };
    if state.waker.is_some() {
        state.accumulated_latest.request(generation, work);
    } else {
        let answer = work(generation);
        apply_accumulated(state, answer);
    }
}

fn apply_accumulated(state: &mut AppState, answer: AccumulatedResult) {
    if answer.generation != state.accumulated_generation {
        return;
    }
    for answer in answer.answers {
        if let Ok(result) = answer.result {
            state
                .replay_results
                .entry(answer.branch)
                .or_default()
                .insert((answer.from, answer.to), Rc::new(result));
        }
    }
    state.sync_replay_state();
    state.touch_active_model();
    state.touch_overlay();
    state.rebuild_layout();
}

/// Compute the history lens' current comparison in the background.
pub(crate) fn start_history_lens(state: &mut AppState) {
    let root = state.root.clone();
    let path = path_var();
    let Some(lens) = state.history_lens.as_mut() else {
        return;
    };
    state.history_lens_serial = state.history_lens_serial.wrapping_add(1);
    let generation = state.history_lens_serial;
    lens.generation = generation;
    lens.loading = true;
    lens.error = None;
    let request = lens.request.clone();
    let work = move |generation| HistoryLensResult {
        generation,
        result: diff_engine::compute(&root, &path, &request).map_err(|error| error.to_string()),
    };
    if state.waker.is_some() {
        state.history_lens_latest.request(generation, work);
    } else {
        let answer = work(generation);
        apply_history_lens(state, answer);
    }
}

fn apply_history_lens(state: &mut AppState, answer: HistoryLensResult) {
    state.apply_history_lens_answer(answer.generation, answer.result);
}

/// Prefetch every missing edge of an anchored history range, nearest focus first.
pub(crate) fn start_history_range(state: &mut AppState) {
    let dag = state.history.dag();
    let missing: Vec<EdgeKey> = state
        .history
        .range_edges(&dag)
        .iter()
        .filter(|edge| {
            !edge.parent().is_working_tree()
                && !edge.child().is_working_tree()
                && state.history.cached_layer(edge).is_none()
        })
        .cloned()
        .collect();
    if missing.is_empty() {
        state.history_range_request = None;
        state.history_range_rx = None;
        return;
    }
    let Some(request) = state.history.request_for_range(&dag) else {
        return;
    };
    if state.history_range_request == Some(request) && state.history_range_rx.is_some() {
        return;
    }
    state.history_range_request = Some(request);
    let root = state.root.clone();
    let path = path_var();
    let waker = state.waker.clone();
    if waker.is_none() {
        for edge in missing {
            let ask = diff_engine::DiffRequest {
                from: side_from_revision(edge.parent()),
                to: side_from_revision(edge.child()),
            };
            let result =
                diff_engine::compute(&root, &path, &ask).map_err(|error| error.to_string());
            let answer = HistoryRangeAnswer {
                request,
                edge,
                result,
            };
            apply_history_range(state, answer);
        }
        state.history_range_request = None;
    } else {
        let (tx, rx) = std::sync::mpsc::channel();
        state.history_range_rx = Some(rx);
        std::thread::spawn(move || {
            for edge in missing {
                let ask = diff_engine::DiffRequest {
                    from: side_from_revision(edge.parent()),
                    to: side_from_revision(edge.child()),
                };
                let result =
                    diff_engine::compute(&root, &path, &ask).map_err(|error| error.to_string());
                let answer = HistoryRangeAnswer {
                    request,
                    edge,
                    result,
                };
                if tx.send(answer).is_err() {
                    break;
                }
                if let Some(waker) = &waker {
                    waker();
                }
            }
        });
    }
}

fn apply_history_range(state: &mut AppState, answer: HistoryRangeAnswer) {
    if state.history_range_request != Some(answer.request) {
        return;
    }
    match answer.result {
        Ok(result) => {
            let layer = layer_from_result(&answer.edge, &result);
            let status = state.history.apply_answer(answer.request, layer);
            if matches!(
                status,
                crate::history::CacheStatus::Inserted
                    | crate::history::CacheStatus::Upgraded
                    | crate::history::CacheStatus::Replaced
                    | crate::history::CacheStatus::Unchanged
            ) {
                state
                    .history
                    .store_lens_result(answer.edge.clone(), std::rc::Rc::new(result));
            }
            let dag = state.history.dag();
            let base = state.expansion.expanded().clone();
            let revealed = state
                .history
                .reveal(&dag, &base, crate::history::RevealConfig::new(64))
                .revealed;
            state.set_history_auto(revealed);
            state.refresh_history_display();
            state.rebuild_layout();
            state.follow_history_focus();
        }
        Err(error) => {
            state
                .history
                .record_layer_failure(answer.request, answer.edge, &error);
        }
    }
}

// ---------------------------------------------------------------------------
// Diff jobs
// ---------------------------------------------------------------------------

/// List the repository's revisions for the history half of the diff pane.
pub(crate) fn start_diff_history(state: &mut AppState) {
    let backend = state.diff.backend;
    let root = state.root.clone();
    let path = path_var();
    let generation = state.diff.history_generation;
    let work = move |generation| HistoryResult {
        generation,
        entries: revisions::list(backend, &root, &path, usize::MAX),
    };
    if state.waker.is_some() {
        state.diff_history_latest.request(generation, work);
    } else {
        let result = work(generation);
        apply_history(state, result);
    }
}

fn apply_history(state: &mut AppState, result: HistoryResult) {
    if result.generation != state.diff.history_generation || !state.diff.open {
        return;
    }
    state.diff.history_loading = false;
    match result.entries {
        Ok(entries) => {
            state.diff.history = entries;
            state.diff.history_error = None;
        }
        Err(error) => {
            state.diff.history.clear();
            state.diff.history_error = Some(error);
        }
    }
}

/// Resolve the default `from` side once for a fresh diff session.
pub(crate) fn start_diff_default(state: &mut AppState) {
    let root = state.root.clone();
    let path = path_var();
    let generation = state.diff.default_generation;
    let work = move |generation| DefaultFromResult {
        generation,
        from: default_side(&root, &path),
    };
    if state.waker.is_some() {
        state.diff_default_latest.request(generation, work);
    } else {
        let result = work(generation);
        apply_default(state, result);
    }
}

/// The first parent of HEAD, or HEAD itself for a root commit, or the working
/// tree when there is no repository. Resolving HEAD as the base of a root
/// commit keeps the first comparison meaningful (working tree against its only
/// commit) instead of a no-op self-comparison.
fn default_side(root: &std::path::Path, path: &std::ffi::OsStr) -> DiffSide {
    let from = revisions::default_from(root, path);
    if matches!(from, DiffSide::WorkingTree) {
        if let Ok(Some(oracle)) = deccy::vcs::open(root, path) {
            if let Ok(head) = oracle.head() {
                return DiffSide::Revision(head.revision);
            }
        }
    }
    from
}

fn apply_default(state: &mut AppState, result: DefaultFromResult) {
    if result.generation != state.diff.default_generation
        || !state.diff.open
        || !state.diff.resolve_default
    {
        return;
    }
    state.diff.resolve_default = false;
    state.diff.from = result.from;
    start_diff_compute(state);
}

/// Recompute the live comparison for the current From/To sides.
pub(crate) fn start_diff_compute(state: &mut AppState) {
    if !state.diff.open {
        return;
    }
    state.diff.generation += 1;
    let generation = state.diff.generation;
    let request = DiffRequest {
        from: state.diff.from.clone(),
        to: state.diff.to.clone(),
    };
    // A new comparison owns the whole loading state: the previous result,
    // display model, pinned change and text viewer all describe the old sides
    // and must not paint stale marks while the new answer is in flight.
    state.diff.loading = true;
    state.diff.error = None;
    state.diff.result = None;
    state.diff.display_model = None;
    state.diff.selected = None;
    state.diff.text = None;
    state.diff.text_generation += 1;
    state.diff_text_latest.cancel();
    state.touch_active_model();
    state.touch_overlay();
    state.rebuild_layout();
    let root = state.root.clone();
    let path = path_var();
    let asked = request.clone();
    let work = move |generation| {
        let result = diff_engine::compute(&root, &path, &asked).map_err(|error| error.to_string());
        DiffComputeResult { generation, result }
    };
    if state.waker.is_some() {
        state.diff_compute_latest.request(generation, work);
    } else {
        let result = work(generation);
        apply_diff_compute(state, result);
    }
}

fn apply_diff_compute(state: &mut AppState, answer: DiffComputeResult) {
    if answer.generation != state.diff.generation || !state.diff.open {
        return;
    }
    state.diff.loading = false;
    match answer.result {
        Ok(result) => {
            // A later successful recompute clears the refusal notice it
            // posted, without disturbing unrelated notices.
            if state.panels.toast == state.diff.error {
                state.panels.toast = None;
            }
            state.diff.error = None;
            let vcs = state
                .model
                .as_ref()
                .map(|model| model.vcs)
                .unwrap_or(deccy::vcs::Backend::None);
            let base = if matches!(result.to, DiffSide::WorkingTree) {
                state
                    .model
                    .clone()
                    .or_else(|| Some(Model::from_snapshot(&state.root, &result.to_snapshot, vcs)))
            } else {
                Some(Model::from_snapshot(&state.root, &result.to_snapshot, vcs))
            };
            state.diff.display_model =
                base.map(|model| crate::model::with_removed(&model, &result.from_snapshot));
            state.diff.result = Some(result);
            state.touch_active_model();
            state.touch_overlay();
            state.rebuild_layout();
        }
        Err(error) => {
            state.diff.error = Some(error.clone());
            state.diff.result = None;
            state.diff.display_model = None;
            state.touch_active_model();
            state.touch_overlay();
            // The refusal is visible three ways: the changelist's own red
            // line, the bottom feedback notice, and a `diff` entry in the
            // drawer's Outputs (no argv, no exit code, the refusal as stderr).
            state.panels.toast = Some(error.clone());
            state.panels.drawer_open = true;
            state.panels.drawer_tab = DrawerTab::Outputs;
            state.runs.push(Run {
                label: "diff".to_string(),
                argv: Vec::new(),
                exit: None,
                stdout: String::new(),
                stderr: error,
            });
            state.rebuild_layout();
        }
    }
}

/// Load the text diff of one changed fact into the centre viewer.
///
/// Rationale bytes come from the answered comparison's two snapshots (no file
/// is read); claim bytes are read from both sides through the capped reader on
/// the worker, so a revision side comes from the VCS, not the working tree.
pub(crate) fn start_diff_text(state: &mut AppState, node: &str, path: &str, title: &str) {
    let history_owner = !state.diff.open;
    // A dirty editor owns the centre and refuses the viewer; a clean one is
    // fine and still paints over the viewer until it closes.
    if state.editor.open && state.editor.dirty {
        state.panels.toast = Some("unsaved changes: save or close the editor first".to_string());
        return;
    }
    let already_open = if history_owner {
        state.history_text.as_ref()
    } else {
        state.diff.text.as_ref()
    }
    .is_some_and(|view| view.node == node && view.path == path);
    if already_open {
        if history_owner {
            state.close_history_text();
        } else {
            state.close_diff_text();
        }
        return;
    }
    let wrap = if history_owner {
        state
            .history_text
            .as_ref()
            .is_some_and(|view| view.wrap)
    } else {
        state.diff.text.as_ref().is_some_and(|view| view.wrap)
    };
    let root = state.root.clone();
    let path_var = path_var();
    let node = node.to_string();
    let path = path.to_string();
    let title = title.to_string();
    let rationale = path.starts_with("rationale/");

    let (from, to, generation, from_rationale, to_rationale) = if history_owner {
        let sides = state
            .accumulated
            .as_ref()
            .and_then(|view| view.provenance.get(&node))
            .map(|prov| {
                (
                    prov.branch.clone(),
                    prov.from.clone(),
                    prov.to.clone(),
                )
            })
            .or_else(|| {
                state.replay.primary_track().map(|track| {
                    let (from, to) = track.range();
                    (track.branch.clone(), from, to)
                })
            });
        let Some((branch, from, to)) = sides else {
            return;
        };
        let cached = state
            .replay_results
            .get(&branch)
            .and_then(|map| map.get(&(from.clone(), to.clone())))
            .cloned();
        let from_rationale = cached
            .as_ref()
            .and_then(|result| {
                result
                    .from_snapshot
                    .node(&node)
                    .and_then(|entry| entry.node.rationale.clone())
            })
            .unwrap_or_default();
        let to_rationale = cached
            .as_ref()
            .and_then(|result| {
                result
                    .to_snapshot
                    .node(&node)
                    .and_then(|entry| entry.node.rationale.clone())
            })
            .unwrap_or_default();
        let view = TextDiffView {
            title: title.clone(),
            path: path.clone(),
            node: node.clone(),
            from: from.clone(),
            to: to.clone(),
            status: TextDiffStatus::Loading,
            wrap,
        };
        state.history_text_generation += 1;
        let generation = state.history_text_generation;
        state.history_text = Some(view);
        (from, to, generation, from_rationale, to_rationale)
    } else {
        let Some(result) = state.diff.result.as_ref() else {
            return;
        };
        let from = result.from.clone();
        let to = result.to.clone();
        let from_rationale = result
            .from_snapshot
            .node(&node)
            .and_then(|entry| entry.node.rationale.clone())
            .unwrap_or_default();
        let to_rationale = result
            .to_snapshot
            .node(&node)
            .and_then(|entry| entry.node.rationale.clone())
            .unwrap_or_default();
        let view = TextDiffView {
            title: title.clone(),
            path: path.clone(),
            node: node.clone(),
            from: from.clone(),
            to: to.clone(),
            status: TextDiffStatus::Loading,
            wrap,
        };
        state.diff.text_generation += 1;
        let generation = state.diff.text_generation;
        state.diff.text = Some(view);
        (from, to, generation, from_rationale, to_rationale)
    };

    let work = move |generation| {
        let status = if rationale {
            text_status(diff_engine::text_diff_full(&from_rationale, &to_rationale))
        } else {
            let oracle = deccy::vcs::open(&root, &path_var).ok().flatten();
            let read = |side: &DiffSide| {
                diff_engine::side_bytes_capped_or_absent(
                    &root,
                    oracle.as_ref(),
                    side,
                    &path,
                    MAX_TEXT_BYTES as u64,
                )
                .map(|bytes| bytes.unwrap_or_default())
            };
            match (read(&from), read(&to)) {
                (Ok(from_bytes), Ok(to_bytes)) => {
                    text_status(diff_engine::text_diff_full(&from_bytes, &to_bytes))
                }
                (Err(error), _) | (_, Err(error)) => TextDiffStatus::Error(error),
            }
        };
        DiffTextResult {
            generation,
            history: history_owner,
            node: node.clone(),
            path: path.clone(),
            title: title.clone(),
            from: from.clone(),
            to: to.clone(),
            status,
        }
    };
    if state.waker.is_some() {
        state.diff_text_latest.request(generation, work);
    } else {
        let answer = work(generation);
        apply_diff_text(state, answer);
    }
}

fn text_status(diff: TextDiff) -> TextDiffStatus {
    match diff {
        TextDiff::Lines(lines) => TextDiffStatus::Lines(lines),
        TextDiff::Binary {
            from_bytes,
            to_bytes,
        } => TextDiffStatus::Binary {
            from_bytes,
            to_bytes,
        },
        TextDiff::TooLarge {
            from_bytes,
            to_bytes,
        } => TextDiffStatus::TooLarge {
            from_bytes,
            to_bytes,
        },
    }
}

fn apply_diff_text(state: &mut AppState, answer: DiffTextResult) {
    if answer.history {
        if answer.generation != state.history_text_generation {
            return;
        }
        let Some(view) = state.history_text.as_mut() else {
            return;
        };
        if view.node != answer.node || view.path != answer.path {
            return;
        }
        view.title = answer.title;
        view.from = answer.from;
        view.to = answer.to;
        view.status = answer.status;
        return;
    }
    if answer.generation != state.diff.text_generation {
        return;
    }
    let Some(view) = state.diff.text.as_mut() else {
        return;
    };
    if view.node != answer.node || view.path != answer.path {
        return;
    }
    view.title = answer.title;
    view.from = answer.from;
    view.to = answer.to;
    view.status = answer.status;
}

// ---------------------------------------------------------------------------
// Conflict jobs
// ---------------------------------------------------------------------------

/// Load the selected conflict path into the workspace.
pub(crate) fn start_conflict_load(state: &mut AppState, path: &str) {
    let backend = state.conflict_backend();
    let root = state.root.clone();
    let path_var = path_var();
    state.conflicts.generation += 1;
    let generation = state.conflicts.generation;
    state.conflicts.loading = true;
    state.conflicts.load_error = None;
    state.conflicts.document = None;
    state.conflicts.region_choices.clear();
    let asked = path.to_string();
    let work = move |generation| ConflictLoadResult {
        generation,
        path: asked.clone(),
        result: crate::conflicts::load(&root, backend, &path_var, &asked)
            .map_err(|refusal| refusal.to_string()),
    };
    if state.waker.is_some() {
        state.conflict_load_latest.request(generation, work);
    } else {
        let answer = work(generation);
        apply_conflict_load(state, answer);
    }
}

fn apply_conflict_load(state: &mut AppState, answer: ConflictLoadResult) {
    if answer.generation != state.conflicts.generation || !state.panels.conflict_mode {
        return;
    }
    let Some(row) = state.selected_conflict_row() else {
        return;
    };
    if row.path != answer.path {
        return;
    }
    state.conflicts.loading = false;
    match answer.result {
        Ok(document) => {
            state.conflicts.region_choices = vec![None; document.regions.len()];
            state.conflicts.document = Some(document);
            state.conflicts.load_error = None;
        }
        Err(error) => {
            state.conflicts.document = None;
            state.conflicts.load_error = Some(error);
        }
    }
}

/// What a resolution button asked for.
#[derive(Clone)]
pub(crate) enum ResolveRequest {
    TakeSide(usize),
    Regions(Vec<Option<crate::conflicts::RegionChoice>>),
    MarkResolved,
}

/// Run one explicit resolution off the UI thread and land its outcome in poll.
pub(crate) fn start_conflict_resolve(state: &mut AppState, request: ResolveRequest) {
    if !state.panels.conflict_mode || state.conflicts.resolving {
        return;
    }
    // One writer at a time: a running CLI action or agent blocks resolution.
    if state.running.is_some() || state.agent.running {
        state.conflicts.notice =
            Some("busy: an action or agent is running; conflict resolution refused".to_string());
        state.conflicts.notice_error = true;
        return;
    }
    let Some(document) = state.conflicts.document.clone() else {
        return;
    };
    let root = state.root.clone();
    let backend = state.conflict_backend();
    let path_var = path_var();
    let path = document.path.clone();
    state.conflicts.resolving = true;
    let asked = path.clone();
    let work = move |()| {
        let outcome = match request {
            ResolveRequest::TakeSide(index) => {
                crate::conflicts::take_side(&root, backend, &path_var, &asked, index)
            }
            ResolveRequest::MarkResolved => {
                crate::conflicts::mark_resolved(&root, backend, &path_var, &asked)
            }
            ResolveRequest::Regions(choices) => {
                // Changed-on-disk guard: only an unchanged file may be written.
                let guard = match document.raw.as_deref() {
                    Some(raw) => std::fs::read(root.join(&asked))
                        .map_err(|error| crate::conflicts::ResolveFailure {
                            wrote: false,
                            refusal: deccy::refusal::Refusal::new(format!(
                                "could not reload {asked} before applying regions"
                            ))
                            .with_evidence(format!("path: {asked}"))
                            .with_evidence(format!("error: {error}")),
                        })
                        .and_then(|bytes| {
                            if bytes == raw.as_bytes() {
                                Ok(())
                            } else {
                                Err(crate::conflicts::ResolveFailure {
                                    wrote: false,
                                    refusal: deccy::refusal::Refusal::new(format!(
                                        "{asked} changed on disk; choose the regions again"
                                    ))
                                    .with_evidence(format!("path: {asked}")),
                                })
                            }
                        }),
                    None => Ok(()),
                };
                guard.and_then(|()| {
                    let bytes = crate::conflicts::resolve_regions(&document, &choices).map_err(
                        |refusal| crate::conflicts::ResolveFailure {
                            wrote: false,
                            refusal,
                        },
                    )?;
                    crate::conflicts::resolve_with_bytes(
                        &root,
                        backend,
                        &path_var,
                        &asked,
                        Some(&bytes),
                    )
                })
            }
        };
        ConflictResolveResult {
            path: asked.clone(),
            outcome,
        }
    };
    if state.waker.is_some() {
        state.conflict_resolve_latest.request((), work);
    } else {
        let answer = work(());
        apply_conflict_resolve(state, answer);
    }
}

fn apply_conflict_resolve(state: &mut AppState, answer: ConflictResolveResult) {
    state.conflicts.resolving = false;
    match answer.outcome {
        Ok(crate::conflicts::ResolveOutcome::Resolved) => {
            state.conflicts.notice = Some(format!("resolved {}", answer.path));
            state.conflicts.notice_error = false;
            state.conflicts.document = None;
            state.conflicts.selected = None;
            state.conflicts.region_choices.clear();
            state.request_reload();
        }
        Ok(crate::conflicts::ResolveOutcome::Partial { message }) => {
            state.conflicts.notice = Some(message);
            state.conflicts.notice_error = false;
            state.request_reload();
            start_conflict_load(state, &answer.path);
        }
        Err(failure) => {
            state.conflicts.notice = Some(failure.refusal.to_string());
            state.conflicts.notice_error = true;
            if failure.wrote {
                start_conflict_load(state, &answer.path);
            }
            state.request_reload();
        }
    }
}

/// `AppSpec::poll`: debounce watcher events, land background loads, collect
/// finished CLI runs, and expire toasts. Returns true when the view changed.
pub(crate) fn poll(state: &mut AppState, now: f64, tx: &mut AppTx) -> bool {
    let mut changed = false;

    if drain_watch(state.watch_rx.as_ref()) {
        let due = now + watch::debounce_interval().as_secs_f64();
        state.watch_due = Some(due);
        tx.wake_at(due);
    }
    if state.watch_due.is_some_and(|due| now >= due) {
        state.watch_due = None;
        state.request_reload();
        changed = true;
    }

    if let Some(loaded) = state.reload_latest.take() {
        state.apply_reload(loaded);
        changed = true;
        tx.instant();
    }

    if let Some(answer) = state.diff_history_latest.take() {
        apply_history(state, answer);
        changed = true;
        tx.instant();
    }
    if let Some(answer) = state.diff_default_latest.take() {
        apply_default(state, answer);
        changed = true;
        tx.instant();
    }
    if let Some(answer) = state.diff_compute_latest.take() {
        apply_diff_compute(state, answer);
        changed = true;
        tx.instant();
    }
    if let Some(answer) = state.diff_text_latest.take() {
        apply_diff_text(state, answer);
        changed = true;
        tx.instant();
    }
    if let Some(answer) = state.history_list_latest.take() {
        apply_history_listing(state, answer);
        changed = true;
        tx.instant();
    }
    if let Some(answer) = state.history_lens_latest.take() {
        apply_history_lens(state, answer);
        changed = true;
        tx.instant();
    }
    if let Some(answer) = state.accumulated_latest.take() {
        apply_accumulated(state, answer);
        changed = true;
        tx.instant();
    }
    {
        let mut disconnected = false;
        let answers: Vec<HistoryRangeAnswer> = match state.history_range_rx.as_ref() {
            Some(rx) => {
                let mut answers = Vec::new();
                loop {
                    match rx.try_recv() {
                        Ok(answer) => answers.push(answer),
                        Err(std::sync::mpsc::TryRecvError::Empty) => break,
                        Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                            disconnected = true;
                            break;
                        }
                    }
                }
                answers
            }
            None => Vec::new(),
        };
        for answer in answers {
            apply_history_range(state, answer);
            changed = true;
            tx.instant();
        }
        if disconnected {
            state.history_range_rx = None;
            state.history_range_request = None;
        }
    }
    if let Some(answer) = state.conflict_load_latest.take() {
        apply_conflict_load(state, answer);
        changed = true;
        tx.instant();
    }
    if let Some(answer) = state.conflict_resolve_latest.take() {
        apply_conflict_resolve(state, answer);
        changed = true;
        tx.instant();
    }
    if let Some(answer) = state.agent_start_latest.take() {
        apply_agent_start(state, answer);
        changed = true;
        tx.instant();
    }
    // A stored composer error belongs to the selection/agent config that
    // produced it; changing either clears it (the draft note is untouched).
    let context = state.agent_composer_context();
    if state
        .agent
        .composer_context
        .as_ref()
        .is_some_and(|recorded| *recorded != context)
    {
        state.agent.spawn_error = None;
        state.agent.composer_context = Some(context);
        changed = true;
        tx.instant();
    }

    if poll_terminal(state, tx) {
        changed = true;
    }
    if poll_agent(state, tx) {
        changed = true;
    }

    let runs = drain_runs(state.run_rx.as_ref());
    if !runs.is_empty() {
        for run in runs {
            state.panels.toast = Some(run.header());
            state.toast_due = Some(now + 2.0);
            state.runs.push(run);
            state.pending_runs = state.pending_runs.saturating_sub(1);
        }
        tx.wake_at(now + 2.0);
        changed = true;
        tx.instant();
        if state.pending_runs == 0 && state.running.is_some() {
            state.running = None;
            // A CLI action may have rewritten the store; refresh from disk.
            state.request_reload();
        }
    }

    if state.toast_due.is_some_and(|due| now >= due) {
        state.toast_due = None;
        state.panels.toast = None;
        changed = true;
    }

    if state.panels.settings_dirty {
        state.save_settings();
        changed = true;
    }

    changed
}

/// Drain PTY output into the vt100 screen, apply a pending resize, and keep
/// the UI waking while the shell is alive.
///
/// The reader thread owns the blocking read; this only takes whatever is
/// already queued, so a slow or silent shell never stalls a frame.
fn poll_terminal(state: &mut AppState, tx: &mut AppTx) -> bool {
    let desired = state.terminal.pane_size.map(|(width, height)| {
        crate::terminal::grid_size(width, height, crate::ui::terminal_view::TERM_FONT)
    });
    let current = state.terminal.size;
    let mut changed = false;
    let mut exited = false;
    let mut resized = None;
    if let Some(session) = state.terminal.session.as_mut() {
        if session.drain() {
            changed = true;
        }
        if let Some(desired) = desired {
            if current != Some(desired) && session.resize(desired).is_ok() {
                resized = Some(desired);
                changed = true;
            }
        }
        exited = session.exited();
    }
    if let Some(size) = resized {
        state.terminal.size = Some(size);
    }
    if exited && !state.terminal.exited {
        state.terminal.exited = true;
        changed = true;
    }
    if changed {
        tx.instant();
    }
    if state.terminal.session.is_some() && !state.terminal.exited && terminal_visible(state) {
        // A PTY read is not tied to Rune's waker, so poll keeps asking for
        // the next frame while the shell can still produce output. A closed
        // or hidden drawer does not need 60 Hz: output waits in the channel
        // and is drained when the Terminal tab is next shown.
        tx.wake_after(std::time::Duration::from_millis(16));
    }
    changed
}

/// Whether the Terminal tab is actually on screen (and so worth polling at
/// frame rate). The PTY keeps running while hidden either way.
fn terminal_visible(state: &AppState) -> bool {
    state.panels.drawer_open && state.panels.drawer_tab == DrawerTab::Terminal
}

/// Collect streaming agent events, land them in the log, and record the exit.
fn poll_agent(state: &mut AppState, tx: &mut AppTx) -> bool {
    let mut events = Vec::new();
    if let Some(session) = &state.agent.session {
        loop {
            match session.try_recv() {
                Ok(event) => events.push(event),
                Err(std::sync::mpsc::TryRecvError::Empty) => break,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => break,
            }
        }
    }
    let mut changed = false;
    for event in events {
        match event {
            AgentEvent::Output { stream, text } => {
                state.agent.log.push(stream, &text);
                changed = true;
            }
            AgentEvent::Exited { code, cancelled } => {
                state.agent.log.finish();
                state.agent.status = Some(AgentStatus::Exited { code, cancelled });
                state.agent.running = false;
                state.agent.quit_armed = false;
                state.agent.session = None;
                clear_agent_quit_notice(state);
                state.request_reload();
                changed = true;
            }
        }
    }
    if changed {
        tx.instant();
    }
    if state.agent.session.is_some() {
        tx.wake_after(std::time::Duration::from_millis(16));
    }
    changed
}

/// Land a finished background spawn: on success adopt the session and close the
/// composer; on failure keep the draft and report the OS error inline.
fn apply_agent_start(state: &mut AppState, answer: AgentStartResult) -> bool {
    state.agent.starting = false;
    match answer.session {
        Ok(session) => {
            state.agent.session = Some(session);
            state.agent.running = true;
            state.agent.status = Some(AgentStatus::Running);
            state.agent.log = crate::agent_run::AgentLog::new();
            state.agent.command = Some(answer.command);
            state.agent.spawn_error = None;
            state.agent.quit_armed = false;
            clear_agent_quit_notice(state);
            state.agent.composer_open = false;
            state.panels.drawer_open = true;
            state.panels.drawer_tab = DrawerTab::Agent;
        }
        Err(error) => {
            state.agent.spawn_error = Some(error);
        }
    }
    true
}

/// Drop only the agent quit warning, leaving unrelated notices alone.
pub(crate) fn clear_agent_quit_notice(state: &mut AppState) {
    if state
        .panels
        .toast
        .as_deref()
        .is_some_and(agent_ui::is_agent_quit_notice)
    {
        state.panels.toast = None;
        state.toast_due = None;
    }
}

/// Run one `deccy` action on worker threads and deliver its [`Run`]s back.
///
/// The binary is resolved once at startup (`--deccy-bin`, `$DECCY_BIN`, then
/// `PATH`), so a press never touches the filesystem for discovery.
pub(crate) fn start_action(state: &mut AppState, action: Action) {
    // A revision basis has no working tree to validate or rewrite.
    if state.on_revision_basis() {
        state.panels.toast = Some(if state.diff.open {
            "this diff shows a revision — actions need the working tree".to_string()
        } else {
            "the history lens is showing a revision — return to the working tree first".to_string()
        });
        return;
    }
    if state.running.is_some() {
        state.panels.toast = Some(format!(
            "{} is still running; wait for it to finish",
            state.running.as_deref().unwrap_or("an action")
        ));
        return;
    }
    if state.agent.running || state.agent.starting {
        // Do not steal the drawer from the Agent tab: the agent owns the UI
        // until it finishes or is cancelled.
        state.panels.toast =
            Some("agent is running; wait for it to finish or cancel it".to_string());
        return;
    }
    let argvs = action.argvs();
    if argvs.is_empty() {
        state.panels.toast = Some(format!("{}: nothing to do", action.label()));
        return;
    }
    let Some(bin) = state.resolved_bin.clone() else {
        state.panels.toast =
            Some("no deccy binary found; pass --deccy-bin or set $DECCY_BIN".to_string());
        return;
    };
    let Some(run_tx) = state.run_tx.clone() else {
        return;
    };
    let waker = state.waker.clone();
    let root = state.root.clone();
    let label = action.label();
    state.running = Some(label.clone());
    state.pending_runs = argvs.len();
    state.panels.drawer_open = true;
    state.panels.drawer_tab = crate::app_state::DrawerTab::Outputs;

    for argv in argvs {
        let run_tx = run_tx.clone();
        let waker = waker.clone();
        let root = root.clone();
        let bin = bin.clone();
        let label = label.clone();
        std::thread::spawn(move || {
            let output = std::process::Command::new(&bin)
                .args(&argv)
                .current_dir(&root)
                .output();
            let run = match output {
                Ok(output) => Run {
                    label,
                    argv,
                    exit: output.status.code(),
                    stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
                    stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
                },
                Err(error) => Run {
                    label,
                    argv,
                    exit: None,
                    stdout: String::new(),
                    stderr: error.to_string(),
                },
            };
            let _ = run_tx.send(run);
            if let Some(waker) = waker {
                waker();
            }
        });
    }
}

/// Resolve the `deccy` binary once at startup, preserving the documented
/// precedence: explicit flag, `$DECCY_BIN`, then each `PATH` directory.
pub(crate) fn resolve_binary(explicit: Option<PathBuf>) -> Option<PathBuf> {
    let env_value = std::env::var_os("DECCY_BIN").map(PathBuf::from);
    let path = std::env::var_os("PATH").unwrap_or_default();
    actions::discover_binary(explicit, env_value, std::env::split_paths(&path))
}

/// A fresh channel for CLI runs; the sender is cloned into worker threads.
pub(crate) fn run_channel() -> (Sender<Run>, Receiver<Run>) {
    std::sync::mpsc::channel()
}

/// The watcher handle type kept in [`AppState`].
pub(crate) type StoreWatcher = Watcher;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::actions::Run;

    #[test]
    fn poll_debounces_a_burst_of_watch_events_into_one_reload() {
        let mut state = AppState::default();
        state.root = std::env::temp_dir().join(format!(
            "deccy-gui-background-debounce-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&state.root);
        let (tx, rx) = std::sync::mpsc::channel();
        state.watch_rx = Some(rx);
        tx.send(()).expect("first event");
        tx.send(()).expect("second event");

        let mut tx = Tx::default();
        poll(&mut state, 10.0, &mut tx);
        assert_eq!(
            state.watch_due,
            Some(10.0 + watch::debounce_interval().as_secs_f64())
        );
        assert!(
            state.load_error.is_none(),
            "nothing reloads before the debounce"
        );

        poll(&mut state, 10.1, &mut tx);
        assert!(state.load_error.is_none(), "still inside the debounce");

        poll(&mut state, 10.2, &mut tx);
        assert_eq!(state.watch_due, None, "one deadline for the whole burst");
        assert!(
            state
                .load_error
                .as_deref()
                .unwrap_or_default()
                .contains("no deccy store"),
            "the debounced reload landed: {:?}",
            state.load_error
        );
    }

    #[test]
    fn poll_collects_finished_runs_and_clears_the_running_label() {
        let mut state = AppState::default();
        let (run_tx, run_rx) = run_channel();
        state.run_tx = Some(run_tx.clone());
        state.run_rx = Some(run_rx);
        state.running = Some("validate".to_string());
        state.pending_runs = 1;
        run_tx
            .send(Run {
                label: "validate".to_string(),
                argv: vec!["validate".to_string()],
                exit: Some(0),
                stdout: "ok\n".to_string(),
                stderr: String::new(),
            })
            .expect("send run");

        let mut tx = Tx::default();
        assert!(poll(&mut state, 1.0, &mut tx));
        assert_eq!(state.runs.len(), 1);
        assert_eq!(state.runs[0].header(), "validate · exit 0");
        assert!(state.running.is_none(), "the last run clears the label");
        assert_eq!(state.panels.toast.as_deref(), Some("validate · exit 0"));
    }
}
