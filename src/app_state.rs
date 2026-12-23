//! Application state hub for the Rune port.
//!
//! One place owns the store, the loaded model, selection/expansion, settings and
//! every pane's state. Everything here is plain data: no Rune element is built
//! in this module (`src/ui` does that), and background plumbing lives behind
//! the type aliases in `src/background.rs`.

use std::fs;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender};

use crate::actions::Run;
use crate::agent_run::{AgentLog, AgentSession};
use crate::agent_ui::AgentStatus;
use crate::background::{
    self, AgentStartLatest, AppWaker, ConflictLoadLatest, ConflictResolveLatest, DefaultFromLatest,
    DiffComputeLatest, DiffTextLatest, HistoryLatest, ReloadLatest, ReloadResult,
};
use crate::conflicts::{ConflictDocument, ConflictState, RegionChoice};
use crate::diff_engine::{DiffLine, DiffResult, DiffSide};
use crate::editor_state::EditorState;
use crate::expansion::ExpansionState;
use crate::field::Field;
use crate::layout::{self, Layout};
use crate::model::{Level, Model, VisNode};
use crate::selection::Selection;
use crate::settings::{self, GroupLayout, Settings};
use crate::terminal::{Session, Size, TermSelection};
use crate::watch::{ReloadState, Watcher};

/// Default rail widths and drawer height, in points.
pub(crate) const DEFAULT_LEFT_W: f32 = 300.0;
pub(crate) const DEFAULT_RIGHT_W: f32 = 380.0;
pub(crate) const DEFAULT_DRAWER_H: f32 = 240.0;

/// Graph pane state: viewport, manual card positions, and what is hidden.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct GraphState {
    pub(crate) zoom: f32,
    pub(crate) pan: (f32, f32),
    /// While true the pane derives zoom/pan from the layout and pane size
    /// (the fitted view); wheel/drag interactions pin the viewport and clear it.
    pub(crate) fit_mode: bool,
    /// Last measured canvas size `(w, h)`, written by the canvas layout watch.
    pub(crate) pane_size: Option<(f32, f32)>,
    /// World-centre overrides from card drags, by node id.
    pub(crate) positions: std::collections::BTreeMap<String, (f32, f32)>,
    /// In-progress marquee rectangle `[x, y, w, h]` in canvas points.
    pub(crate) marquee: Option<[f32; 4]>,
    pub(crate) hide_connectors: bool,
    pub(crate) hide_evaluation: bool,
    pub(crate) focused: Option<String>,
}

impl Default for GraphState {
    fn default() -> Self {
        Self {
            zoom: 1.0,
            pan: (0.0, 0.0),
            fit_mode: true,
            pane_size: None,
            positions: std::collections::BTreeMap::new(),
            marquee: None,
            hide_connectors: false,
            hide_evaluation: false,
            focused: None,
        }
    }
}

/// Which side a history click relocates while its marker is armed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DiffTarget {
    From,
    To,
}

/// What a centre text-diff viewer currently holds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum TextDiffStatus {
    Loading,
    Lines(Vec<DiffLine>),
    Binary { from_bytes: usize, to_bytes: usize },
    TooLarge { from_bytes: usize, to_bytes: usize },
    Error(String),
}

/// One fact text diff opened in the centre pane.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct TextDiffView {
    /// The header title: `rationale` or the claim path.
    pub(crate) title: String,
    /// The store-relative path the fact names (`rationale/<id>.md` or a claim path).
    pub(crate) path: String,
    /// The node whose fact this is.
    pub(crate) node: String,
    pub(crate) from: DiffSide,
    pub(crate) to: DiffSide,
    pub(crate) status: TextDiffStatus,
    pub(crate) wrap: bool,
}

/// Diff pane state: the requested sides, the history list and the last answered
/// comparison, plus the centre text-diff viewer.
pub(crate) struct DiffState {
    pub(crate) open: bool,
    pub(crate) from: DiffSide,
    pub(crate) to: DiffSide,
    /// The default `from` side has not been resolved yet.
    pub(crate) resolve_default: bool,
    pub(crate) default_generation: u64,
    /// Bumped on every compute request; older answers are dropped.
    pub(crate) generation: u64,
    pub(crate) result: Option<DiffResult>,
    pub(crate) error: Option<String>,
    pub(crate) loading: bool,
    pub(crate) history: Vec<crate::revisions::HistoryEntry>,
    pub(crate) history_error: Option<String>,
    pub(crate) history_loading: bool,
    pub(crate) history_generation: u64,
    pub(crate) backend: deccy::vcs::Backend,
    /// The armed From/To marker, if any.
    pub(crate) marker: Option<DiffTarget>,
    /// The changelist node whose Changes section is pinned.
    pub(crate) selected: Option<String>,
    /// The centre text-diff viewer.
    pub(crate) text: Option<TextDiffView>,
    pub(crate) text_generation: u64,
    /// The `to` side's graph (a revision snapshot, or the working model) plus
    /// every removed card: what the canvas draws while diff mode is open.
    pub(crate) display_model: Option<Model>,
}

impl Default for DiffState {
    fn default() -> Self {
        Self {
            open: false,
            from: DiffSide::WorkingTree,
            to: DiffSide::WorkingTree,
            resolve_default: false,
            default_generation: 0,
            generation: 0,
            result: None,
            error: None,
            loading: false,
            history: Vec::new(),
            history_error: None,
            history_loading: false,
            history_generation: 0,
            backend: deccy::vcs::Backend::None,
            marker: None,
            selected: None,
            text: None,
            text_generation: 0,
            display_model: None,
        }
    }
}

/// Conflict pane state: the VCS conflict list plus one opened document.
pub(crate) struct ConflictPaneState {
    pub(crate) state: ConflictState,
    pub(crate) document: Option<ConflictDocument>,
    pub(crate) selected: Option<usize>,
    /// A document load is in flight for the selected row.
    pub(crate) loading: bool,
    pub(crate) load_error: Option<String>,
    /// Bumped on every document load; older answers are dropped.
    pub(crate) generation: u64,
    /// The outcome notice shown in the list pane (and kept across the reload it
    /// triggers): `resolved <path>`, a partial notice or a refusal.
    pub(crate) notice: Option<String>,
    /// The notice is an error and paints in red.
    pub(crate) notice_error: bool,
    /// A resolution is in flight.
    pub(crate) resolving: bool,
    /// One choice per parsed region of the open document.
    pub(crate) region_choices: Vec<Option<RegionChoice>>,
}

impl Default for ConflictPaneState {
    fn default() -> Self {
        Self {
            state: ConflictState::default(),
            document: None,
            selected: None,
            loading: false,
            load_error: None,
            generation: 0,
            notice: None,
            notice_error: false,
            resolving: false,
            region_choices: Vec::new(),
        }
    }
}

/// Which drawer tab is showing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum DrawerTab {
    #[default]
    Terminal,
    Outputs,
    Agent,
}

impl DrawerTab {
    pub(crate) const ALL: [DrawerTab; 3] =
        [DrawerTab::Terminal, DrawerTab::Outputs, DrawerTab::Agent];

    pub(crate) fn label(self) -> &'static str {
        match self {
            DrawerTab::Terminal => "Terminal",
            DrawerTab::Outputs => "Outputs",
            DrawerTab::Agent => "Agent",
        }
    }
}

/// Spotlight filters shared by the rail and the graph.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Filters {
    pub(crate) stale: bool,
    pub(crate) drift: bool,
    pub(crate) problems: bool,
}

impl Filters {
    pub(crate) fn any(self) -> bool {
        self.stale || self.drift || self.problems
    }

    pub(crate) fn active_count(self) -> usize {
        usize::from(self.stale) + usize::from(self.drift) + usize::from(self.problems)
    }

    /// A filter set with nothing active matches everything; otherwise ANY active
    /// filter may match, and a `problems` filter only matches validate problems
    /// (not work items such as stale or drift).
    pub(crate) fn matches(self, model: &Model, id: &str) -> bool {
        if !self.any() {
            return true;
        }
        let Some(node) = model.nodes.get(id) else {
            return false;
        };
        (self.stale && node.bad.stale > 0)
            || (self.drift && node.bad.drift > 0)
            || (self.problems
                && node.findings.iter().any(|index| {
                    model
                        .findings
                        .get(*index)
                        .is_some_and(|finding| finding.level == Level::Problem)
                }))
    }
}

/// Drawer, toast, inspector and search state shared by the panes.
pub(crate) struct PanelState {
    pub(crate) drawer_open: bool,
    pub(crate) drawer_tab: DrawerTab,
    pub(crate) drawer_height: f32,
    pub(crate) left_width: f32,
    pub(crate) right_width: f32,
    pub(crate) toast: Option<String>,
    pub(crate) inspector: Option<String>,
    pub(crate) search: String,
    pub(crate) search_edit: Field,
    pub(crate) actions_open: bool,
    pub(crate) filters_open: bool,
    pub(crate) settings_open: bool,
    pub(crate) filters: Filters,
    pub(crate) context_menu: Option<String>,
    /// Claim path whose right-click menu is open.
    pub(crate) claim_menu: Option<String>,
    pub(crate) hover_card: Option<String>,
    /// Height/width before the current resize drag started.
    pub(crate) drag_start: Option<f32>,
    pub(crate) conflict_mode: bool,
    pub(crate) settings_dirty: bool,
}

impl Default for PanelState {
    fn default() -> Self {
        Self {
            drawer_open: false,
            drawer_tab: DrawerTab::Terminal,
            drawer_height: DEFAULT_DRAWER_H,
            left_width: DEFAULT_LEFT_W,
            right_width: DEFAULT_RIGHT_W,
            toast: None,
            inspector: None,
            search: String::new(),
            search_edit: Field::default(),
            actions_open: false,
            filters_open: false,
            settings_open: false,
            filters: Filters::default(),
            context_menu: None,
            claim_menu: None,
            hover_card: None,
            drag_start: None,
            conflict_mode: false,
            settings_dirty: false,
        }
    }
}

/// Agent composer/run state.
#[derive(Default)]
pub(crate) struct AgentState {
    pub(crate) composer_open: bool,
    pub(crate) note: String,
    pub(crate) note_edit: Field,
    pub(crate) running: bool,
    /// A spawn is queued on a worker; the composer waits for its answer.
    pub(crate) starting: bool,
    /// What the composer showed when a stored submit error was recorded, so a
    /// selection or agent-config change can clear the stale error while the
    /// note is preserved.
    pub(crate) composer_context: Option<(Vec<String>, Option<String>)>,
    pub(crate) status: Option<AgentStatus>,
    pub(crate) log: AgentLog,
    pub(crate) quit_armed: bool,
    /// The live process, held until its exit event lands.
    pub(crate) session: Option<AgentSession>,
    /// The literal command template of the last run (with `{prompt}` intact).
    pub(crate) command: Option<String>,
    /// Why the last `run agent` could not spawn; shown in the composer.
    pub(crate) spawn_error: Option<String>,
}

/// Embedded terminal state.
#[derive(Default)]
pub(crate) struct TerminalState {
    pub(crate) open: bool,
    pub(crate) session: Option<Session>,
    pub(crate) size: Option<Size>,
    pub(crate) selection: Option<TermSelection>,
    /// Cell where the current pointer drag started; a move turns it into a
    /// selection, while a plain click just clears the old one.
    pub(crate) drag_anchor: Option<(usize, usize)>,
    /// Last measured terminal pane size `(w, h)`, written by the layout watch.
    pub(crate) pane_size: Option<(f32, f32)>,
    /// Unspent wheel travel, so fractional deltas add up to whole rows.
    pub(crate) scroll_remainder: f32,
    /// A failed PTY spawn, explained in the drawer instead of panicking.
    pub(crate) error: Option<String>,
    /// The shell process has exited (the screen and scrollback remain readable).
    pub(crate) exited: bool,
}

/// The state passed to `AppSpec`: launch configuration plus the loaded store
/// and every pane's state. Fields are extended by later UI phases.
pub(crate) struct AppState {
    pub(crate) root: PathBuf,
    pub(crate) deccy_bin: Option<PathBuf>,
    /// `deccy` resolved at startup from the flag, `$DECCY_BIN`, then `PATH`.
    pub(crate) resolved_bin: Option<PathBuf>,
    pub(crate) model: Option<Model>,
    pub(crate) load_error: Option<String>,
    pub(crate) layout: Option<Layout>,
    pub(crate) selection: Selection,
    pub(crate) expansion: ExpansionState,
    pub(crate) settings: Settings,
    pub(crate) reload: ReloadState,
    /// The latest requested store generation (bumped when a load is asked for).
    pub(crate) generation: u64,
    /// The generation whose model was actually applied last. Caches keyed on
    /// store content use this, never the request generation, so an in-flight
    /// reload cannot populate them from the old model under the new number.
    pub(crate) applied_generation: u64,
    pub(crate) watcher: Option<Watcher>,
    /// Unit notifications from the store watcher (drained in `poll`).
    pub(crate) watch_rx: Option<Receiver<()>>,
    /// When the debounced reload is due, on the app clock.
    pub(crate) watch_due: Option<f64>,
    /// Waker for background workers, installed by `AppSpec::setup`.
    pub(crate) waker: Option<AppWaker>,
    /// Latest-wins slot for background store loads.
    pub(crate) reload_latest: ReloadLatest,
    /// Latest-wins slots for diff history, default side, comparisons and text diffs.
    pub(crate) diff_history_latest: HistoryLatest,
    pub(crate) diff_default_latest: DefaultFromLatest,
    pub(crate) diff_compute_latest: DiffComputeLatest,
    pub(crate) diff_text_latest: DiffTextLatest,
    /// Latest-wins slots for conflict document loads and resolutions.
    pub(crate) conflict_load_latest: ConflictLoadLatest,
    pub(crate) conflict_resolve_latest: ConflictResolveLatest,
    pub(crate) agent_start_latest: AgentStartLatest,
    pub(crate) runs: Vec<Run>,
    /// Sender cloned into CLI worker threads.
    pub(crate) run_tx: Option<Sender<Run>>,
    /// Settings writes are handed to a worker thread, never done in `poll`.
    pub(crate) settings_tx: Option<Sender<Settings>>,
    /// Finished CLI runs, drained in `poll`.
    pub(crate) run_rx: Option<Receiver<Run>>,
    pub(crate) running: Option<String>,
    pub(crate) pending_runs: usize,
    pub(crate) toast_due: Option<f64>,
    pub(crate) graph: GraphState,
    pub(crate) diff: DiffState,
    pub(crate) conflicts: ConflictPaneState,
    pub(crate) panels: PanelState,
    pub(crate) agent: AgentState,
    pub(crate) terminal: TerminalState,
    pub(crate) editor: EditorState,
    /// The selected node's rationale prose, cached by `(node id, pointer,
    /// store generation)`. The inspector renders this value; it never reads
    /// the rationale file itself.
    pub(crate) rationale_cache: Option<((String, String, u64), Result<String, String>)>,
}

impl Default for AppState {
    fn default() -> Self {
        Self {
            root: std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
            deccy_bin: None,
            resolved_bin: None,
            model: None,
            load_error: None,
            layout: None,
            selection: Selection::new(),
            expansion: ExpansionState::new(),
            settings: Settings::default(),
            reload: ReloadState::default(),
            generation: 0,
            applied_generation: 0,
            watcher: None,
            watch_rx: None,
            watch_due: None,
            waker: None,
            reload_latest: ReloadLatest::default(),
            diff_history_latest: HistoryLatest::default(),
            diff_default_latest: DefaultFromLatest::default(),
            diff_compute_latest: DiffComputeLatest::default(),
            diff_text_latest: DiffTextLatest::default(),
            conflict_load_latest: ConflictLoadLatest::default(),
            conflict_resolve_latest: ConflictResolveLatest::default(),
            agent_start_latest: AgentStartLatest::default(),
            runs: Vec::new(),
            run_tx: None,
            settings_tx: None,
            run_rx: None,
            running: None,
            pending_runs: 0,
            toast_due: None,
            graph: GraphState::default(),
            diff: DiffState::default(),
            conflicts: ConflictPaneState::default(),
            panels: PanelState::default(),
            agent: AgentState::default(),
            terminal: TerminalState::default(),
            editor: EditorState::default(),
            rationale_cache: None,
        }
    }
}

impl AppState {
    /// Launch state: keep the CLI's root and binary, read settings, load once.
    ///
    /// The startup load stays synchronous so the first frame (including a
    /// headless `--tree` snapshot) already shows the store. Everything after
    /// startup (watcher reloads, CLI actions) runs through `background`.
    pub(crate) fn new(root: PathBuf, deccy_bin: Option<PathBuf>) -> Self {
        let (run_tx, run_rx) = background::run_channel();
        let (settings_tx, settings_rx) = std::sync::mpsc::channel::<Settings>();
        let settings_root = root.clone();
        std::thread::spawn(move || {
            while let Ok(settings) = settings_rx.recv() {
                persist_settings(&settings_root, &settings);
            }
        });
        let resolved_bin = background::resolve_binary(deccy_bin.clone());
        let mut state = Self {
            root,
            deccy_bin,
            resolved_bin,
            run_tx: Some(run_tx),
            settings_tx: Some(settings_tx),
            run_rx: Some(run_rx),
            ..Self::default()
        };
        state.load_settings();
        state.reload();
        state
    }

    fn load_settings(&mut self) {
        let Ok(text) = fs::read_to_string(settings::path(&self.root)) else {
            return;
        };
        if let Ok(settings) = settings::parse(&text) {
            self.settings = settings;
        }
    }

    /// Toggle one decision's expansion (the card's +/- chip or a menu row) and
    /// rebuild the layout so the visible card set follows the expansion state.
    pub(crate) fn toggle_expansion(&mut self, id: &str) {
        let changed = match &self.model {
            Some(model) => self.expansion.toggle(model, id),
            None => false,
        };
        if changed {
            self.rebuild_layout();
        }
    }

    /// Expand every expandable decision and rebuild the graph layout, exactly
    /// like the card's own +/- chip (expand all must not only update the rail).
    pub(crate) fn expand_all(&mut self) {
        let before = self.expansion.clone();
        if let Some(model) = &self.model {
            self.expansion.expand_all(model);
        }
        if self.expansion != before {
            self.rebuild_layout();
        }
    }

    pub(crate) fn collapse_all(&mut self) {
        if self.expansion.expanded().is_empty() {
            return;
        }
        self.expansion.collapse_all();
        self.rebuild_layout();
    }

    /// How many unresolved VCS conflicts the loaded store reported.
    pub(crate) fn conflict_count(&self) -> usize {
        match &self.conflicts.state {
            ConflictState::Ready(rows) => rows.len(),
            _ => 0,
        }
    }

    /// Persist the settings document after a toggle. The actual write runs on
    /// the settings worker thread so `poll`/the UI thread never blocks on disk.
    pub(crate) fn save_settings(&mut self) {
        match &self.settings_tx {
            Some(tx) => {
                let _ = tx.send(self.settings.clone());
            }
            // A hand-built state (tests) has no worker: write synchronously.
            None => persist_settings(&self.root, &self.settings),
        }
        self.panels.settings_dirty = false;
    }

    /// The model the graph and selection currently draw: the diff `to` side
    /// while diff mode shows an answered comparison, otherwise the loaded
    /// working-tree model.
    pub(crate) fn active_model(&self) -> Option<&Model> {
        if self.diff.open {
            if let Some(display) = &self.diff.display_model {
                return Some(display);
            }
        }
        self.model.as_ref()
    }

    /// Whether diff mode is showing a revision on its `to` side. Working-tree
    /// actions (and anything that would write the store) are withheld there.
    pub(crate) fn on_revision_basis(&self) -> bool {
        self.diff.open && matches!(self.diff.to, DiffSide::Revision(_))
    }

    /// Ids the graph currently draws: expansion decides which decisions (and
    /// their connector/ghost paths) are present, then connectors follow the
    /// hide-evaluation setting.
    pub(crate) fn graph_visible_nodes(&self) -> std::collections::BTreeSet<String> {
        let Some(model) = self.active_model() else {
            return Default::default();
        };
        let hide = self.settings.hide_evaluation;
        let diff_active = self.diff.result.is_some();
        crate::expansion::effective_visible_nodes(model, &self.expansion, hide, diff_active)
    }

    /// Rebuild the graph layout from the current model, expansion and settings.
    /// Manual drag positions survive by id for the flow layout.
    pub(crate) fn rebuild_layout(&mut self) {
        let Some(model) = self.active_model().cloned() else {
            self.layout = None;
            return;
        };
        let hide = self.settings.hide_evaluation;
        let visible = self.graph_visible_nodes();
        self.layout = Some(if self.settings.group_by_type {
            match self.settings.group_layout {
                GroupLayout::Lanes => layout::layout_by_type_with_visible(&model, hide, &visible),
                GroupLayout::Clusters => {
                    layout::layout_by_type_clusters_with_visible(&model, hide, &visible)
                }
            }
        } else {
            // The flow layout must obey the same connector/evaluation hiding as
            // the rail and the grouped layouts, and honour dragged positions.
            layout::layout_visible_with(&model, &self.graph.positions, hide, &visible)
        });
        // A stale selection pointing at a now-hidden node is reconciled away.
        let order: Vec<String> = model
            .order
            .iter()
            .filter(|id| visible.contains(*id))
            .cloned()
            .collect();
        self.selection.retain(&order);
        self.refresh_rationale_cache();
    }

    /// Whether the inspector is showing the Rationale tab.
    fn rationale_tab_active(&self) -> bool {
        self.panels.inspector.as_deref() == Some("rationale")
    }

    /// The composer's selection + agent-configuration identity. A stored
    /// submit error belongs to one identity: when it changes, the error is
    /// stale and clears while the draft note survives.
    pub(crate) fn agent_composer_context(&self) -> (Vec<String>, Option<String>) {
        let ids = self
            .model
            .as_ref()
            .map(|model| self.selection.ids_in_order(&model.order))
            .unwrap_or_default();
        let agent = Some(format!(
            "{}|{}",
            self.settings
                .agent
                .as_ref()
                .map(|config| config.command.join("\u{1f}"))
                .unwrap_or_default(),
            self.settings.agent_error.as_deref().unwrap_or("")
        ));
        (ids, agent)
    }

    /// Refresh the cached rationale prose for the current selection.
    ///
    /// Called after every selection change, tab switch and reload. The cache
    /// key includes the store generation, so a reload always re-reads; while
    /// the key is unchanged this is a no-op and the render path stays free of
    /// disk I/O. A missing/unreadable file is cached as its error too.
    pub(crate) fn refresh_rationale_cache(&mut self) {
        // Diff mode renders rationale from the comparison's snapshots; never
        // read a working-tree file for it.
        if self.diff.open {
            self.rationale_cache = None;
            return;
        }
        if !self.rationale_tab_active() {
            self.rationale_cache = None;
            return;
        }
        let Some(id) = self.selection.primary().map(str::to_string) else {
            self.rationale_cache = None;
            return;
        };
        let Some(pointer) = self
            .model
            .as_ref()
            .and_then(|model| model.nodes.get(&id))
            .and_then(|node| node.rationale.clone())
        else {
            self.rationale_cache = None;
            return;
        };
        let key = (id, pointer, self.applied_generation);
        if self
            .rationale_cache
            .as_ref()
            .is_some_and(|(cached, _)| *cached == key)
        {
            return;
        }
        let value = match crate::editor_state::resolve_rationale(&self.root, &key.1) {
            Ok(path) => crate::editor_state::read_text(&path),
            Err(error) => Err(error),
        };
        self.rationale_cache = Some((key, value));
    }

    /// The cached rationale prose for `node`, or `None` when it has not been
    /// loaded for this selection/generation.
    pub(crate) fn rationale_prose(&self, node: &VisNode) -> Option<&Result<String, String>> {
        let pointer = node.rationale.as_ref()?;
        self.rationale_cache.as_ref().and_then(|(key, value)| {
            (key.0 == node.id && &key.1 == pointer && key.2 == self.applied_generation)
                .then_some(value)
        })
    }

    /// Reload the store synchronously and rebuild the layout (startup path).
    pub(crate) fn reload(&mut self) {
        self.reload.reloading = true;
        self.generation += 1;
        let generation = self.generation;
        let result = background::load_store(&self.root);
        self.apply_reload(ReloadResult { generation, result });
    }

    /// Ask for a reload; coalesces while another load is in flight.
    pub(crate) fn request_reload(&mut self) {
        if !self.reload.request() {
            return;
        }
        self.start_reload();
    }

    fn start_reload(&mut self) {
        self.generation += 1;
        let generation = self.generation;
        let root = self.root.clone();
        if self.waker.is_some() {
            // Runs on Rune's worker pool; `poll` takes the answer on the UI thread.
            self.reload_latest
                .request((root, generation), |(root, generation)| ReloadResult {
                    generation,
                    result: background::load_store(&root),
                });
        } else {
            let result = background::load_store(&root);
            self.apply_reload(ReloadResult { generation, result });
        }
    }

    /// Land one finished load (if it is still the newest) and start any queued
    /// follow-up that arrived while it was in flight.
    pub(crate) fn apply_reload(&mut self, loaded: ReloadResult) {
        if loaded.generation == self.generation {
            match loaded.result {
                Ok(model) => {
                    self.applied_generation = loaded.generation;
                    // The model changed: cached prose from the previous model
                    // must never answer under the new generation.
                    self.rationale_cache = None;
                    self.expansion.prune(&model);
                    self.selection.retain(&model.order);
                    self.conflicts.state = model.conflicts.clone();
                    self.reconcile_conflict_document();
                    self.model = Some(model);
                    self.load_error = None;
                    // While diff mode is open the canvas keeps showing the
                    // answered comparison; the fresh working model only feeds
                    // a recompute. Otherwise the layout follows the reload.
                    if self.diff.open {
                        background::start_diff_compute(self);
                    } else {
                        self.rebuild_layout();
                    }
                    // A store created after launch was not watchable at setup;
                    // start_watcher is a no-op while one is already live.
                    if self.waker.is_some() {
                        background::start_watcher(self);
                    }
                }
                Err(error) => {
                    // A failed reload leaves an open diff (and its displayed
                    // comparison) alone; only the working view is torn down.
                    if self.diff.open {
                        self.load_error = Some(error);
                    } else {
                        self.model = None;
                        self.layout = None;
                        self.load_error = Some(error);
                    }
                }
            }
        }
        if self.reload.finished() {
            self.request_reload();
        }
    }

    // -- diff mode ---------------------------------------------------------

    /// Enter diff mode: reset the comparison, start listing history and
    /// resolve the default `from` side off the UI thread.
    pub(crate) fn open_diff(&mut self) {
        if self.diff.open {
            return;
        }
        self.close_conflict_mode();
        self.diff.open = true;
        self.diff.from = DiffSide::WorkingTree;
        self.diff.to = DiffSide::WorkingTree;
        self.diff.resolve_default = true;
        self.diff.default_generation += 1;
        self.diff.generation += 1;
        self.diff.history_generation += 1;
        self.diff.text_generation += 1;
        self.diff.result = None;
        self.diff.error = None;
        self.diff.loading = true;
        self.diff.marker = None;
        self.diff.selected = None;
        self.diff.text = None;
        self.diff.display_model = None;
        self.diff.backend = self
            .model
            .as_ref()
            .map(|model| model.vcs)
            .unwrap_or(deccy::vcs::Backend::None);
        self.diff.history.clear();
        self.diff.history_error = None;
        self.diff.history_loading = true;
        self.rebuild_layout();
        background::start_diff_history(self);
        background::start_diff_default(self);
    }

    /// Leave diff mode and restore the working-tree graph.
    pub(crate) fn close_diff(&mut self) {
        if !self.diff.open {
            return;
        }
        self.diff.open = false;
        self.diff.generation += 1;
        self.diff.default_generation += 1;
        self.diff.history_generation += 1;
        self.diff.text_generation += 1;
        self.diff.resolve_default = false;
        self.diff.marker = None;
        self.diff.selected = None;
        self.diff.text = None;
        self.diff.display_model = None;
        self.diff.result = None;
        self.diff.loading = false;
        self.diff_compute_latest.cancel();
        self.diff_text_latest.cancel();
        self.diff_default_latest.cancel();
        self.rebuild_layout();
    }

    /// `d`: toggle diff mode (closing conflict mode when it opens).
    pub(crate) fn toggle_diff(&mut self) {
        if self.diff.open {
            self.close_diff();
        } else {
            self.close_conflict_mode();
            self.open_diff();
        }
    }

    /// Close the centre text-diff viewer only.
    pub(crate) fn close_diff_text(&mut self) {
        if self.diff.text.is_some() {
            self.diff.text = None;
            self.diff.text_generation += 1;
            self.diff_text_latest.cancel();
        }
    }

    // -- conflict mode -----------------------------------------------------

    pub(crate) fn conflict_backend(&self) -> deccy::vcs::Backend {
        self.model
            .as_ref()
            .map(|model| model.vcs)
            .unwrap_or(deccy::vcs::Backend::None)
    }

    /// Open conflict mode (closing diff mode and its viewer first).
    pub(crate) fn open_conflict_mode(&mut self) {
        if self.panels.conflict_mode {
            return;
        }
        self.close_diff();
        self.panels.conflict_mode = true;
    }

    /// Leave conflict mode and clear the workspace.
    pub(crate) fn close_conflict_mode(&mut self) {
        if !self.panels.conflict_mode {
            return;
        }
        self.panels.conflict_mode = false;
        self.conflicts.selected = None;
        self.conflicts.document = None;
        self.conflicts.load_error = None;
        self.conflicts.loading = false;
        self.conflicts.region_choices.clear();
        self.conflicts.notice = None;
        self.conflicts.notice_error = false;
        self.conflicts.generation += 1;
    }

    /// `c`: toggle conflict mode (closing diff mode when it opens).
    pub(crate) fn toggle_conflict_mode(&mut self) {
        if self.panels.conflict_mode {
            self.close_conflict_mode();
        } else {
            self.open_conflict_mode();
        }
    }

    /// After a reload, reconcile the open conflict workspace with the fresh
    /// conflict list: still conflicted reloads it (resetting region choices),
    /// no longer listed closes it with the resolved notice.
    fn reconcile_conflict_document(&mut self) {
        if !self.panels.conflict_mode {
            return;
        }
        let Some(path) = self.conflicts.document.as_ref().map(|doc| doc.path.clone()) else {
            return;
        };
        let index = match &self.conflicts.state {
            ConflictState::Ready(rows) => rows.iter().position(|row| row.path == path),
            _ => None,
        };
        match index {
            Some(index) => {
                self.conflicts.selected = Some(index);
                crate::background::start_conflict_load(self, &path);
            }
            None => {
                self.conflicts.document = None;
                self.conflicts.selected = None;
                self.conflicts.region_choices.clear();
                self.conflicts.notice = Some(format!("resolved {path}"));
                self.conflicts.notice_error = false;
            }
        }
    }

    /// The selected conflict row, when the list holds it.
    pub(crate) fn selected_conflict_row(&self) -> Option<&crate::conflicts::ConflictRow> {
        let index = self.conflicts.selected?;
        match &self.conflicts.state {
            ConflictState::Ready(rows) => rows.get(index),
            _ => None,
        }
    }
}

/// Write one settings document. Runs on the settings worker thread (or inline
/// for a hand-built state without a worker).
fn persist_settings(root: &std::path::Path, settings: &Settings) {
    let path = settings::path(root);
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let _ = fs::write(path, settings::render(settings));
}
