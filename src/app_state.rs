//! Application state hub for the Rune port.
//!
//! One place owns the store, the loaded model, selection/expansion, settings and
//! every pane's state. Everything here is plain data: no Rune element is built
//! in this module (`src/ui` does that), and background plumbing lives behind
//! the type aliases in `src/background.rs`.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::mpsc::{Receiver, Sender};

use crate::actions::Run;
use crate::agent_run::{AgentLog, AgentSession};
use crate::agent_ui::AgentStatus;
use crate::background::{
    self, AccumulatedLatest, AgentStartLatest, AppWaker, ConflictLoadLatest, ConflictResolveLatest,
    DefaultFromLatest, DiffComputeLatest, DiffTextLatest, HistoryLatest, HistoryLensLatest,
    HistoryListLatest, ReloadLatest, ReloadResult, SharedReplaySnapshots,
};
use crate::conflicts::{ConflictDocument, ConflictState, RegionChoice};
use crate::diff_engine::{DiffLine, DiffRequest, DiffResult, DiffSide};
use crate::editor_state::EditorState;
use crate::expansion::ExpansionState;
use crate::field::Field;
use crate::graph::WorldGeometry;
use crate::graph_cache::{
    read_cache, write_cache, GraphCache, NeighbourhoodKey, SettingsKey, VisibleIdsKey, VisibleKey,
};
use crate::history::RevisionId;
use crate::history_view::{
    side_from_revision, HistoryListing, HistoryVersionEntry, HistoryVersions, HistoryView,
    StackInfo,
};
use crate::layout::{self, Layout};
use crate::model::{Level, Model, VisNode};
use crate::replay::{AccumulatedView, ReplaySelection};
use crate::revisions::{HistoryEntry, HistoryGraph, HistoryRef};
use crate::selection::Selection;
use crate::settings::{self, GroupLayout, Settings};
use crate::terminal::{Session, Size, TermSelection};
use crate::watch::{ReloadState, Watcher};
use ru::{Live, LiveText};
use rune as ru;

/// Default right rail width and drawer height, in points.
pub(crate) const DEFAULT_RIGHT_W: f32 = 380.0;
pub(crate) const DEFAULT_DRAWER_H: f32 = 240.0;

/// Graph pane state: viewport, manual card positions, and what is hidden.
#[derive(Debug, Clone)]
pub(crate) struct GraphState {
    pub(crate) zoom: f32,
    pub(crate) pan: (f32, f32),
    /// Live world-container offset (`pan + layout.bounds.origin * zoom`) and
    /// scale (`zoom`) bound to the canvas; pan/zoom handlers update these and
    /// call `Tx::live_only()` so Rune never re-runs the view.
    pub(crate) cam_pan: Live<[f32; 2]>,
    pub(crate) cam_zoom: Live<f32>,
    /// Header zoom percentage updated live without rebuilding the graph view.
    pub(crate) zoom_text: LiveText,
    /// Per-card live opacity bindings so search/filter/selection dimming does not
    /// rebuild card subtrees (or a memoized card at all).
    pub(crate) card_opacity: RefCell<std::collections::BTreeMap<String, Live<f32>>>,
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
            cam_pan: Live::new([0.0, 0.0]),
            cam_zoom: Live::new(1.0),
            zoom_text: LiveText::new("100%"),
            card_opacity: RefCell::new(std::collections::BTreeMap::new()),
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

/// Which side the canvas is showing: the working tree, or a revision (its label).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Basis {
    WorkingTree,
    Revision(String),
}

/// The history lens' own comparison state. Compare keeps `DiffState`; the two
/// are separate so moving the history cursor never retargets an open Compare.
pub(crate) struct HistoryLens {
    pub(crate) request: DiffRequest,
    pub(crate) result: Option<DiffResult>,
    pub(crate) error: Option<String>,
    pub(crate) loading: bool,
    pub(crate) generation: u64,
    pub(crate) display_model: Option<Model>,
    pub(crate) text: Option<TextDiffView>,
    pub(crate) text_generation: u64,
    /// Whether the lens' async answer should recentre the graph (initial
    /// startup listing never pans the first frame).
    pub(crate) follow: bool,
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
    /// Whether the left history overlay shell is open (non-modal).
    pub(crate) history_overlay_open: bool,
    pub(crate) settings_dirty: bool,
}

impl Default for PanelState {
    fn default() -> Self {
        Self {
            drawer_open: false,
            drawer_tab: DrawerTab::Terminal,
            drawer_height: DEFAULT_DRAWER_H,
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
            history_overlay_open: true,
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
    /// Bumped whenever the layout geometry changes; keys the world shape cache.
    pub(crate) layout_rev: u64,
    /// Pre-computed world-space shape geometry for the current layout revision.
    pub(crate) world_geometry: RefCell<Option<(u64, Rc<WorldGeometry>)>>,
    pub(crate) selection: Selection,
    pub(crate) expansion: ExpansionState,
    pub(crate) settings: Settings,
    pub(crate) reload: ReloadState,
    /// The latest requested store generation (bumped when a load is asked for).
    pub(crate) generation: u64,
    /// Persistent history panel and lens state.
    pub(crate) history: HistoryView,
    /// Raw revision listing retained for the VCS graph overlay and replay tracks.
    pub(crate) history_entries: Rc<Vec<HistoryEntry>>,
    pub(crate) history_refs: Rc<Vec<HistoryRef>>,
    pub(crate) history_heads: Rc<Vec<crate::replay::BranchHead>>,
    /// Cached lane graph, revision->row index and keyed row names for the listing.
    pub(crate) history_graph: Rc<HistoryGraph>,
    pub(crate) history_row_index: Rc<HashMap<String, usize>>,
    pub(crate) history_row_keys: Rc<Vec<String>>,
    pub(crate) history_gutter_keys: Rc<Vec<String>>,
    pub(crate) history_working_copy_index: Option<usize>,
    /// Selected branches, their replay bases/foci and the accumulated view.
    pub(crate) replay: ReplaySelection,
    pub(crate) replay_results:
        BTreeMap<String, BTreeMap<(DiffSide, DiffSide), Rc<DiffResult>>>,
    pub(crate) accumulated: Option<AccumulatedView>,
    pub(crate) history_display_model: Option<Model>,
    pub(crate) history_scroll_y: f32,
    pub(crate) history_scroll_viewport_h: f32,
    pub(crate) accumulated_generation: u64,
    /// Bumped whenever the active graph overlay marks can change; keys the
    /// cached `OverlayState` so per-frame views only clone an `Rc`.
    pub(crate) overlay_rev: u64,
    pub(crate) overlay_cache: RefCell<Option<(u64, Rc<crate::ui::centre::OverlayState>)>>,
    pub(crate) accumulated_latest: AccumulatedLatest,
    pub(crate) replay_snapshots: SharedReplaySnapshots,
    /// The normal-view history text diff viewer.
    pub(crate) history_text: Option<TextDiffView>,
    pub(crate) history_text_generation: u64,
    pub(crate) history_lens: Option<HistoryLens>,
    pub(crate) history_auto: BTreeSet<String>,
    /// Cards the user collapsed while they were expanded only by the temporary
    /// history reveal. Subtracted from `effective_expansion`, never from the
    /// base expansion.
    pub(crate) history_collapsed: BTreeSet<String>,
    /// Bumped whenever `history_auto` or `history_collapsed` changes.
    pub(crate) history_auto_rev: u64,
    /// Bumped whenever the active/displayed model can have changed.
    pub(crate) active_model_rev: u64,
    /// Derived graph visibility/order/adjacency/search caches.
    pub(crate) graph_cache: RefCell<GraphCache>,
    pub(crate) history_versions: Option<HistoryVersions>,
    pub(crate) history_lens_serial: u64,
    pub(crate) history_request: Option<crate::history::RequestId>,
    pub(crate) history_range_request: Option<crate::history::RequestId>,
    pub(crate) history_range_rx: Option<Receiver<crate::background::HistoryRangeAnswer>>,
    pub(crate) history_list_generation: u64,
    /// Branch filter text field for the history panel.
    pub(crate) history_branch_edit: Field,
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
    /// Latest-wins slots for the persistent history listing and lens compute.
    pub(crate) history_list_latest: HistoryListLatest,
    pub(crate) history_lens_latest: HistoryLensLatest,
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
            layout_rev: 0,
            world_geometry: RefCell::new(None),
            selection: Selection::new(),
            expansion: ExpansionState::new(),
            settings: Settings::default(),
            reload: ReloadState::default(),
            generation: 0,
            history: HistoryView::new(),
            history_entries: Rc::new(Vec::new()),
            history_refs: Rc::new(Vec::new()),
            history_heads: Rc::new(Vec::new()),
            history_graph: Rc::new(HistoryGraph {
                rows: Vec::new(),
                lane_count: 0,
            }),
            history_row_index: Rc::new(HashMap::new()),
            history_row_keys: Rc::new(Vec::new()),
            history_gutter_keys: Rc::new(Vec::new()),
            history_working_copy_index: None,
            replay: ReplaySelection::new(),
            replay_results: BTreeMap::new(),
            accumulated: None,
            history_display_model: None,
            history_scroll_y: 0.0,
            history_scroll_viewport_h: 400.0,
            accumulated_generation: 0,
            overlay_rev: 0,
            overlay_cache: RefCell::new(None),
            accumulated_latest: AccumulatedLatest::default(),
            replay_snapshots: std::sync::Arc::new(std::sync::Mutex::new(Default::default())),
            history_text: None,
            history_text_generation: 0,
            history_lens: None,
            history_auto: BTreeSet::new(),
            history_collapsed: BTreeSet::new(),
            history_auto_rev: 0,
            active_model_rev: 0,
            graph_cache: RefCell::new(GraphCache::default()),
            history_versions: None,
            history_lens_serial: 0,
            history_request: None,
            history_range_request: None,
            history_range_rx: None,
            history_list_generation: 0,
            history_branch_edit: Field::default(),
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
            history_list_latest: HistoryListLatest::default(),
            history_lens_latest: HistoryLensLatest::default(),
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

    /// Synchronous history bootstrap for waker-less unit tests; the real app
    /// starts the same work asynchronously from `background::setup`.
    pub(crate) fn bootstrap_history(&mut self) {
        if matches!(self.history.listing(), HistoryListing::Idle) {
            crate::background::start_history_listing(self);
        }
    }

    pub(crate) fn touch_active_model(&mut self) {
        self.active_model_rev = self.active_model_rev.wrapping_add(1);
    }

    /// Invalidate the cached overlay mark structure used by the graph canvas.
    pub(crate) fn touch_overlay(&mut self) {
        self.overlay_rev = self.overlay_rev.wrapping_add(1);
    }

    /// The cached mark/dim overlay structure for the current diff/accumulated
    /// view. Only the `Rc` is cloned per frame.
    pub(crate) fn overlay_state(&self) -> Rc<crate::ui::centre::OverlayState> {
        let key = self.overlay_rev;
        let cached = {
            let cache = std::cell::RefCell::borrow(&self.overlay_cache);
            cache
                .as_ref()
                .filter(|(rev, _)| *rev == key)
                .map(|(_, value)| value.clone())
        };
        if let Some(cached) = cached {
            return cached;
        }
        let value = Rc::new(crate::ui::centre::OverlayState::from_state(self));
        *self.overlay_cache.borrow_mut() = Some((key, value.clone()));
        value
    }

    /// Whether `node` has a provenance entry in the active accumulated view.
    pub(crate) fn has_accumulated_provenance(&self, node: &str) -> bool {
        !self.diff.open
            && self
                .accumulated
                .as_ref()
                .is_some_and(|view| view.provenance.contains_key(node))
    }

    /// Whether clicking a fact (claim/rationale) should open the centre text
    /// diff instead of the editor: Compare, a historical focus, or a node with
    /// an accumulated provenance mark.
    pub(crate) fn should_open_fact_diff(&self, node: &str) -> bool {
        self.diff.open || self.on_revision_basis() || self.has_accumulated_provenance(node)
    }

    /// Install a freshly listed revision history, caching the lane graph, row
    /// index and row keys once per listing.
    pub(crate) fn install_history_listing(
        &mut self,
        entries: Vec<HistoryEntry>,
        refs: Vec<HistoryRef>,
    ) {
        let heads = crate::replay::branch_heads(&entries, &refs);
        let graph = crate::revisions::history_graph(&entries);
        let mut index: HashMap<String, usize> = HashMap::with_capacity(entries.len());
        let mut row_keys = Vec::with_capacity(entries.len());
        let mut gutter_keys = Vec::with_capacity(entries.len());
        let mut working_copy_index = None;
        let mut used = BTreeSet::new();
        for (position, entry) in entries.iter().enumerate() {
            index.insert(entry.revision.clone(), position);
            if entry.working_copy && working_copy_index.is_none() {
                working_copy_index = Some(position);
            }
            let base: String = entry.revision.chars().take(8).collect();
            let suffix = if base.is_empty() {
                position.to_string()
            } else if used.insert(base.clone()) {
                base
            } else {
                format!("{base}-{position}")
            };
            row_keys.push(format!("vcs-row-{suffix}"));
            gutter_keys.push(format!("vcs-gutter-{suffix}"));
        }
        self.history_entries = Rc::new(entries);
        self.history_refs = Rc::new(refs);
        self.history_heads = Rc::new(heads);
        self.history_graph = Rc::new(graph);
        self.history_row_index = Rc::new(index);
        self.history_row_keys = Rc::new(row_keys);
        self.history_gutter_keys = Rc::new(gutter_keys);
        self.history_working_copy_index = working_copy_index;
    }

    /// Drop the cached raw listing after a failed listing.
    pub(crate) fn clear_history_listing(&mut self) {
        self.history_entries = Rc::new(Vec::new());
        self.history_refs = Rc::new(Vec::new());
        self.history_heads = Rc::new(Vec::new());
        self.history_graph = Rc::new(HistoryGraph {
            rows: Vec::new(),
            lane_count: 0,
        });
        self.history_row_index = Rc::new(HashMap::new());
        self.history_row_keys = Rc::new(Vec::new());
        self.history_gutter_keys = Rc::new(Vec::new());
        self.history_working_copy_index = None;
    }

    pub(crate) fn set_history_auto(&mut self, revealed: BTreeSet<String>) {
        let collapsed: BTreeSet<String> = self
            .history_collapsed
            .intersection(&revealed)
            .cloned()
            .collect();
        self.set_history_reveal_state(revealed, collapsed);
    }

    pub(crate) fn clear_history_auto(&mut self) {
        self.set_history_reveal_state(BTreeSet::new(), BTreeSet::new());
    }

    fn set_history_reveal_state(
        &mut self,
        auto: BTreeSet<String>,
        collapsed: BTreeSet<String>,
    ) {
        if self.history_auto != auto || self.history_collapsed != collapsed {
            self.history_auto = auto;
            self.history_collapsed = collapsed;
            self.history_auto_rev = self.history_auto_rev.wrapping_add(1);
        }
    }

    fn set_history_collapsed(&mut self, collapsed: BTreeSet<String>) {
        if self.history_collapsed != collapsed {
            self.history_collapsed = collapsed;
            self.history_auto_rev = self.history_auto_rev.wrapping_add(1);
        }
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
        if self.active_model().is_none() {
            return;
        }
        let effective = self.effective_expansion();
        let was_effective = effective.is_expanded(id);
        let base = self.expansion.is_expanded(id);
        let auto = self.history_auto.contains(id);
        let collapsed = self.history_collapsed.contains(id);
        let mut changed = false;
        if was_effective {
            if base {
                // Normal base-expanded card: collapse base expansion. If the
                // temporary reveal also includes it, suppress that too so the
                // click is visibly effective.
                if self.expansion.collapse(id) {
                    changed = true;
                }
                if auto && !collapsed {
                    let mut next = self.history_collapsed.clone();
                    next.insert(id.to_string());
                    self.set_history_collapsed(next);
                }
            } else if auto && !collapsed {
                // History-revealed only: collapse via override without
                // touching the user's base expansion.
                let mut next = self.history_collapsed.clone();
                next.insert(id.to_string());
                self.set_history_collapsed(next);
                changed = true;
            }
        } else if auto && collapsed {
            // Undo a previous temporary-reveal collapse without polluting base.
            let mut next = self.history_collapsed.clone();
            next.remove(id);
            self.set_history_collapsed(next);
            changed = true;
        } else {
            let basis = self.basis();
            let model = Self::select_active_model(
                self.diff.open,
                self.diff.display_model.as_ref(),
                self.history_display_model.as_ref(),
                matches!(basis, Basis::WorkingTree),
                self.model.as_ref(),
            );
            let changed_base = match model {
                Some(model) => self.expansion.expand(model, id),
                None => false,
            };
            if changed_base {
                changed = true;
                if collapsed {
                    let mut next = self.history_collapsed.clone();
                    next.remove(id);
                    self.set_history_collapsed(next);
                }
            }
        }
        if changed {
            self.rebuild_layout();
        }
    }

    /// Expand every expandable decision and rebuild the graph layout, exactly
    /// like the card's own +/- chip (expand all must not only update the rail).
    pub(crate) fn expand_all(&mut self) {
        let before = self.expansion.clone();
        {
            let basis = self.basis();
            let model = Self::select_active_model(
                self.diff.open,
                self.diff.display_model.as_ref(),
                self.history_display_model.as_ref(),
                matches!(basis, Basis::WorkingTree),
                self.model.as_ref(),
            );
            if let Some(model) = model {
                self.expansion.expand_all(model);
            }
        }
        let had_collapsed = !self.history_collapsed.is_empty();
        if had_collapsed {
            self.set_history_collapsed(BTreeSet::new());
        }
        if self.expansion != before || had_collapsed {
            self.update_history_reveal();
            self.rebuild_layout();
        }
    }

    pub(crate) fn collapse_all(&mut self) {
        let base_nonempty = !self.expansion.expanded().is_empty();
        let auto_to_collapse = self
            .history_auto
            .iter()
            .any(|id| !self.history_collapsed.contains(id));
        if !base_nonempty && !auto_to_collapse {
            return;
        }
        self.expansion.collapse_all();
        // Recompute the temporary reveal over the now-collapsed base, then
        // override every auto-revealed card so "collapse all" collapses the
        // effective view too without disposing of the reveal itself.
        self.update_history_reveal();
        if !self.history_auto.is_empty() {
            let collapsed = self.history_auto.clone();
            self.set_history_collapsed(collapsed);
        }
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
        Self::select_active_model(
            self.diff.open,
            self.diff.display_model.as_ref(),
            self.history_display_model.as_ref(),
            matches!(self.basis(), Basis::WorkingTree),
            self.model.as_ref(),
        )
    }

    /// Select the displayed model from disjoint field borrows so callers can
    /// mutate unrelated state (e.g. expansion) while validating against it.
    fn select_active_model<'a>(
        diff_open: bool,
        diff_display: Option<&'a Model>,
        history_display: Option<&'a Model>,
        working_tree: bool,
        model: Option<&'a Model>,
    ) -> Option<&'a Model> {
        if diff_open {
            if let Some(display) = diff_display {
                return Some(display);
            }
            // A revision side while loading or after a refusal has no answered
            // model: never fall back to the working tree behind it.
            return if working_tree { model } else { None };
        }
        if let Some(display) = history_display {
            return Some(display);
        }
        if working_tree {
            model
        } else {
            None
        }
    }

    /// The comparison the canvas paints for Compare. The normal view uses
    /// [`Self::accumulated`] instead, so this stays Compare-only.
    pub(crate) fn active_result(&self) -> Option<&DiffResult> {
        if self.diff.open {
            self.diff.result.as_ref()
        } else {
            None
        }
    }

    /// The accumulated union of the selected branches' replay ranges.
    pub(crate) fn accumulated_view(&self) -> Option<&AccumulatedView> {
        if self.diff.open {
            None
        } else {
            self.accumulated.as_ref()
        }
    }

    /// The active overlay mark for one node id: Compare marks when Compare is
    /// open, otherwise the accumulated normal-view mark.
    pub(crate) fn active_mark(&self, id: &str) -> Option<crate::diff_engine::Mark> {
        if self.diff.open {
            self.diff.result.as_ref().and_then(|result| result.marks.get(id).copied())
        } else {
            self.accumulated
                .as_ref()
                .and_then(|view| view.marks.get(id).copied())
        }
    }

    /// The text diff viewer the centre should show, if any.
    pub(crate) fn active_text(&self) -> Option<&TextDiffView> {
        if self.diff.open {
            self.diff.text.as_ref()
        } else {
            self.history_text.as_ref()
        }
    }

    /// Which side the canvas is showing: Compare names its requested `to` side
    /// immediately (the landed result describes that same side once it arrives),
    /// and the history lens names its focused revision immediately.
    pub(crate) fn basis(&self) -> Basis {
        if self.diff.open {
            return match &self.diff.to {
                DiffSide::Revision(_) => Basis::Revision(self.diff.to.label()),
                DiffSide::WorkingTree => Basis::WorkingTree,
            };
        }
        if let Some(track) = self.replay.primary_track() {
            return match &track.focus {
                RevisionId::Commit(revision) => Basis::Revision(revision.clone()),
                RevisionId::WorkingTree => Basis::WorkingTree,
            };
        }
        Basis::WorkingTree
    }

    /// `false` exactly when `basis()` is a revision.
    pub(crate) fn shows_working_tree(&self) -> bool {
        matches!(self.basis(), Basis::WorkingTree)
    }

    /// The scope guard for mutating actions: the displayed version must be the
    /// working tree and the history cursor must not be parked on a revision.
    pub(crate) fn can_mutate(&self) -> bool {
        self.shows_working_tree()
    }

    /// Whether a revision basis or historical focus is showing. Working-tree
    /// actions (and anything that would write the store) are withheld there.
    pub(crate) fn on_revision_basis(&self) -> bool {
        !self.can_mutate()
    }

    /// The expansion state actually laid out: the user's base expansion plus
    /// the history lens' temporary ancestor reveal.
    pub(crate) fn effective_expansion(&self) -> Rc<ExpansionState> {
        let key = (self.expansion.revision(), self.history_auto_rev);
        if let Some(cached) = read_cache(&self.graph_cache, |cache| cache.expansion.get(&key)) {
            return cached;
        }
        let auto_visible: BTreeSet<String> = self
            .history_auto
            .iter()
            .filter(|id| !self.history_collapsed.contains(*id))
            .cloned()
            .collect();
        let value = Rc::new(if auto_visible.is_empty() {
            self.expansion.clone()
        } else {
            self.expansion.union(&auto_visible)
        });
        write_cache(&self.graph_cache, |cache| {
            cache.expansion.set(key, value.clone())
        });
        value
    }

    fn settings_key(&self) -> SettingsKey {
        SettingsKey::new(&self.settings)
    }

    fn visible_key(&self) -> VisibleKey {
        VisibleKey {
            model_rev: self.active_model_rev,
            settings: self.settings_key(),
            expansion_rev: self.expansion.revision(),
            history_auto_rev: self.history_auto_rev,
            diff_active: self.active_result().is_some(),
        }
    }

    /// Ids the graph currently draws: expansion decides which decisions (and
    /// their connector/ghost paths) are present, then connectors follow the
    /// hide-evaluation setting.
    pub(crate) fn graph_visible_nodes(&self) -> Rc<BTreeSet<String>> {
        let key = self.visible_key();
        if let Some(cached) = read_cache(&self.graph_cache, |cache| cache.visible_nodes.get(&key)) {
            return cached;
        }
        let expansion = self.effective_expansion();
        let value = match self.active_model() {
            Some(model) => {
                let mut visible = crate::expansion::effective_visible_nodes(
                    model,
                    &expansion,
                    key.settings.hide_evaluation,
                    key.diff_active,
                );
                if !self.diff.open {
                    if let Some(accumulated) = &self.accumulated {
                        // Accumulated marks (added/removed/changed) are always
                        // shown, even under the collapsed default expansion.
                        for id in accumulated.marks.keys() {
                            if model.nodes.contains_key(id) {
                                visible.insert(id.clone());
                            }
                        }
                    }
                }
                Rc::new(visible)
            }
            None => Rc::new(BTreeSet::new()),
        };
        write_cache(&self.graph_cache, |cache| {
            cache.visible_nodes.set(key, value.clone())
        });
        value
    }

    /// Store nodes in rail order with hidden evaluation connectors dropped.
    pub(crate) fn cached_store_order(&self) -> Rc<Vec<String>> {
        let key = (self.active_model_rev, self.settings_key());
        if let Some(cached) = read_cache(&self.graph_cache, |cache| cache.store_order.get(&key)) {
            return cached;
        }
        let value = Rc::new(match self.active_model() {
            Some(model) => model
                .order
                .iter()
                .filter(|id| model.nodes.contains_key(*id))
                .filter(|id| {
                    !key.1.hide_evaluation
                        || model.nodes[*id].kind != deccy::record::Kind::Connector
                })
                .cloned()
                .collect(),
            None => Vec::new(),
        });
        write_cache(&self.graph_cache, |cache| {
            cache.store_order.set(key, value.clone())
        });
        value
    }

    /// Store order narrowed to currently visible cards.
    pub(crate) fn cached_selectable_order(&self) -> Rc<Vec<String>> {
        let key = self.visible_key();
        if let Some(cached) =
            read_cache(&self.graph_cache, |cache| cache.selectable_order.get(&key))
        {
            return cached;
        }
        let visible = self.graph_visible_nodes();
        let value: Rc<Vec<String>> = Rc::new(
            self.cached_store_order()
                .iter()
                .filter(|id| visible.contains(*id))
                .cloned()
                .collect(),
        );
        write_cache(&self.graph_cache, |cache| {
            cache.selectable_order.set(key, value.clone())
        });
        value
    }

    fn cached_search_index(
        &self,
    ) -> Rc<std::collections::BTreeMap<String, crate::graph_cache::SearchHaystack>> {
        let key = self.active_model_rev;
        if let Some(cached) = read_cache(&self.graph_cache, |cache| cache.search_index.get(&key)) {
            return cached;
        }
        let value = Rc::new(match self.active_model() {
            Some(model) => GraphCache::search_index_for(model),
            None => Default::default(),
        });
        write_cache(&self.graph_cache, |cache| {
            cache.search_index.set(key, value.clone())
        });
        value
    }

    /// Whether `id` matches an already lowercased search query.
    pub(crate) fn search_matches(&self, id: &str, query_lower: &str) -> bool {
        self.cached_search_index()
            .get(id)
            .is_some_and(|haystack| haystack.matches(query_lower))
    }

    /// Visible selectable order narrowed by the search query and filters.
    pub(crate) fn cached_visible_ids(&self) -> Rc<Vec<String>> {
        let key = VisibleIdsKey {
            visible: self.visible_key(),
            selection: self.selection.clone(),
            filters: self.panels.filters,
            search: self.panels.search.clone(),
        };
        if let Some(cached) = read_cache(&self.graph_cache, |cache| cache.visible_ids.get(&key)) {
            return cached;
        }
        let query = self.panels.search.trim().to_lowercase();
        let index = self.cached_search_index();
        let value = Rc::new(match self.active_model() {
            Some(model) => self
                .cached_selectable_order()
                .iter()
                .filter(|id| self.panels.filters.matches(model, id))
                .filter(|id| {
                    query.is_empty()
                        || index
                            .get(*id)
                            .is_some_and(|haystack| haystack.matches(&query))
                })
                .cloned()
                .collect(),
            None => Vec::new(),
        });
        write_cache(&self.graph_cache, |cache| {
            cache.visible_ids.set(key, value.clone())
        });
        value
    }

    fn cached_adjacency(&self) -> Rc<std::collections::BTreeMap<String, BTreeSet<String>>> {
        let key = self.active_model_rev;
        if let Some(cached) = read_cache(&self.graph_cache, |cache| cache.adjacency.get(&key)) {
            return cached;
        }
        let value = Rc::new(match self.active_model() {
            Some(model) => GraphCache::adjacency_for(model),
            None => Default::default(),
        });
        write_cache(&self.graph_cache, |cache| {
            cache.adjacency.set(key, value.clone())
        });
        value
    }

    /// Union of the visible neighbourhoods of every selected id.
    pub(crate) fn cached_selected_neighbourhood(&self) -> Option<Rc<BTreeSet<String>>> {
        let key = NeighbourhoodKey {
            model_rev: self.active_model_rev,
            settings: self.settings_key(),
            selection: self.selection.clone(),
        };
        if let Some(cached) = read_cache(&self.graph_cache, |cache| cache.neighbourhood.get(&key)) {
            return cached;
        }
        let value = match self.active_model() {
            Some(model) => GraphCache::neighbourhood_for(
                model,
                &self.selection,
                key.settings.hide_evaluation,
                &self.cached_adjacency(),
            )
            .map(Rc::new),
            None => {
                if self.selection.is_empty() {
                    None
                } else {
                    Some(Rc::new(BTreeSet::new()))
                }
            }
        };
        write_cache(&self.graph_cache, |cache| {
            cache.neighbourhood.set(key, value.clone())
        });
        value
    }

    /// Rebuild the graph layout from the current model, expansion and settings.
    /// Manual drag positions survive by id for the flow layout.
    pub(crate) fn rebuild_layout(&mut self) {
        if self.active_model().is_none() {
            self.layout = None;
            self.graph.card_opacity.borrow_mut().clear();
            self.layout_rev = self.layout_rev.wrapping_add(1);
            if !self.graph.fit_mode {
                self.sync_camera_live(crate::graph::Viewport {
                    pan: self.graph.pan,
                    zoom: self.graph.zoom,
                });
            }
            return;
        }
        let built = {
            let model = self.active_model().expect("active model checked above");
            let hide = self.settings.hide_evaluation;
            let visible = self.graph_visible_nodes();
            let layout = if self.settings.group_by_type {
                match self.settings.group_layout {
                    GroupLayout::Lanes => {
                        layout::layout_by_type_with_visible(model, hide, &visible)
                    }
                    GroupLayout::Clusters => {
                        layout::layout_by_type_clusters_with_visible(model, hide, &visible)
                    }
                }
            } else {
                // The flow layout must obey the same connector/evaluation hiding
                // as the rail and the grouped layouts, and honour dragged positions.
                layout::layout_visible_with(model, &self.graph.positions, hide, &visible)
            };
            // A stale selection pointing at a now-hidden node is reconciled away.
            let order: Vec<String> = model
                .order
                .iter()
                .filter(|id| visible.contains(*id))
                .cloned()
                .collect();
            (layout, order)
        };
        self.layout = Some(built.0);
        if let Some(layout) = &self.layout {
            let cards: BTreeSet<&str> = layout.cards.iter().map(|card| card.id.as_str()).collect();
            self.graph
                .card_opacity
                .borrow_mut()
                .retain(|id, _| cards.contains(id.as_str()));
        }
        self.layout_rev = self.layout_rev.wrapping_add(1);
        if !self.graph.fit_mode {
            self.sync_camera_live(crate::graph::Viewport {
                pan: self.graph.pan,
                zoom: self.graph.zoom,
            });
        }
        self.selection.retain(&built.1);
        self.refresh_rationale_cache();
    }

    /// The camera actually displayed for `pane`: the fitted view while
    /// `fit_mode` is on, otherwise the pinned wheel/drag camera.
    pub(crate) fn camera_viewport(&self, pane: (f32, f32)) -> crate::graph::Viewport {
        if self.graph.fit_mode {
            if let Some(layout) = &self.layout {
                return crate::graph::Viewport::fit(&layout.bounds, pane, &layout.zoom_to_fit);
            }
        }
        crate::graph::Viewport {
            pan: self.graph.pan,
            zoom: self.graph.zoom,
        }
    }

    /// Publish `viewport` to the live camera bindings. The world container is
    /// placed at `(0, 0)` with children translated by `-bounds.origin`, so the
    /// live offset is `pan + bounds.origin * zoom` to keep
    /// `screen = world * zoom + pan` exact.
    pub(crate) fn sync_camera_live(&self, viewport: crate::graph::Viewport) {
        let (ox, oy) = self
            .layout
            .as_ref()
            .map(|layout| (layout.bounds.x, layout.bounds.y))
            .unwrap_or((0.0, 0.0));
        self.graph.cam_pan.set([
            viewport.pan.0 + ox * viewport.zoom,
            viewport.pan.1 + oy * viewport.zoom,
        ]);
        self.graph.cam_zoom.set(viewport.zoom);
        self.graph
            .zoom_text
            .set(format!("{:.0}%", viewport.zoom * 100.0));
    }

    /// Pin the camera to `viewport` and publish it live.
    pub(crate) fn set_camera(&mut self, viewport: crate::graph::Viewport) {
        self.graph.fit_mode = false;
        self.graph.zoom = viewport.zoom;
        self.graph.pan = viewport.pan;
        self.sync_camera_live(viewport);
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
        // Diff mode and a historical history lens render rationale from the
        // comparison's snapshots; never read a working-tree file for them.
        if self.diff.open || self.on_revision_basis() {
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
                    self.touch_active_model();
                    // The model changed: cached prose from the previous model
                    // must never answer under the new generation.
                    self.rationale_cache = None;
                    self.expansion.prune(&model);
                    self.selection.retain(&model.order);
                    self.conflicts.state = model.conflicts.clone();
                    self.reconcile_conflict_document();
                    // Working-tree history content is generation-scoped: a store
                    // reload invalidates working-tree replay answers while
                    // immutable revision ranges stay cached.
                    self.history.bump_working();
                    self.clear_history_auto();
                    self.history_text = None;
                    self.history_text_generation += 1;
                    for results in self.replay_results.values_mut() {
                        results.retain(|(from, to), _| {
                            !matches!(from, DiffSide::WorkingTree)
                                && !matches!(to, DiffSide::WorkingTree)
                        });
                    }
                    self.replay_results.retain(|_, results| !results.is_empty());
                    self.model = Some(model);
                    self.load_error = None;
                    // While diff mode is open the canvas keeps showing the
                    // answered comparison; the fresh working model only feeds
                    // a recompute. Otherwise the layout follows the reload.
                    if self.diff.open {
                        background::start_diff_compute(self);
                    } else {
                        self.sync_replay_state();
                        self.rebuild_layout();
                        background::start_accumulated(self);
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
                        self.layout_rev = self.layout_rev.wrapping_add(1);
                        self.load_error = Some(error);
                        self.touch_active_model();
                    }
                }
            }
        }
        if self.reload.finished() {
            self.request_reload();
        }
    }

    // -- history lens ------------------------------------------------------

    /// The persistent history panel state.
    pub(crate) fn history(&self) -> &HistoryView {
        &self.history
    }

    /// The persistent history panel state, mutably.
    pub(crate) fn history_mut(&mut self) -> &mut HistoryView {
        &mut self.history
    }

    /// Whether Compare is explicitly open. The history lens is not Compare.
    pub(crate) fn compare_open(&self) -> bool {
        self.diff.open
    }

    /// Open Compare without toggling an already open comparison closed.
    pub(crate) fn open_compare(&mut self) {
        if !self.diff.open {
            self.open_diff();
        }
    }

    /// Close Compare, leaving the history panel mounted and focused.
    pub(crate) fn close_compare(&mut self) {
        if self.diff.open {
            self.close_diff();
        }
    }

    /// The temporary reveal paths the history focus adds over the base expansion.
    pub(crate) fn history_auto_expansion(&self) -> BTreeSet<String> {
        self.history_auto.clone()
    }

    /// One node's history stack in the current contributed state.
    pub(crate) fn history_stack(&self, node: &str) -> Option<StackInfo> {
        self.history.stack_info(&self.history.dag(), node)
    }

    /// Open the read-only Versions rail for `node` without moving the cursor.
    pub(crate) fn open_history_versions(&mut self, node: &str) {
        let Some(info) = self.history_stack(node) else {
            return;
        };
        let branch_of = |revision: &RevisionId| match revision {
            RevisionId::Commit(id) => match self.history.listing() {
                HistoryListing::Ready(rows) => rows
                    .iter()
                    .find(|row| row.revision == *id)
                    .map(|row| row.branch.clone())
                    .or_else(|| self.history.selection().primary().map(str::to_string))
                    .unwrap_or_default(),
                _ => self
                    .history
                    .selection()
                    .primary()
                    .map(str::to_string)
                    .unwrap_or_default(),
            },
            RevisionId::WorkingTree => "working tree".to_string(),
        };
        let entries = info
            .versions
            .iter()
            .map(|version| HistoryVersionEntry {
                branch: branch_of(&version.origin),
                revision: version.origin.clone(),
                digest: version.digest.clone(),
            })
            .collect();
        self.history_versions = Some(HistoryVersions {
            node: node.to_string(),
            entries,
            selected: Vec::new(),
        });
    }

    /// The Versions rail, when one is open.
    pub(crate) fn history_versions(&self) -> Option<&HistoryVersions> {
        self.history_versions.as_ref()
    }

    /// Select one row in the Versions rail (toggling it).
    pub(crate) fn select_history_version(&mut self, index: usize) {
        let Some(rail) = self.history_versions.as_mut() else {
            return;
        };
        if index >= rail.entries.len() {
            return;
        }
        if let Some(position) = rail.selected.iter().position(|selected| *selected == index) {
            rail.selected.remove(position);
        } else {
            rail.selected.push(index);
        }
    }

    /// Open an explicit Compare of two Versions rows; the history cursor stays put.
    pub(crate) fn compare_history_versions(&mut self, from: usize, to: usize) {
        let Some(rail) = self.history_versions.as_ref() else {
            return;
        };
        let (Some(from), Some(to)) = (rail.entries.get(from), rail.entries.get(to)) else {
            return;
        };
        let from_side = side_from_revision(&from.revision);
        let to_side = side_from_revision(&to.revision);
        self.start_compare_sides(from_side, to_side);
    }

    /// Whether the Versions rail can compare `index` with the history focus.
    pub(crate) fn can_compare_history_version_with_focus(&self, index: usize) -> bool {
        let Some(rail) = self.history_versions.as_ref() else {
            return false;
        };
        let Some(entry) = rail.entries.get(index) else {
            return false;
        };
        entry.revision != self.history.focus()
    }

    /// Open an explicit Compare of one Versions row with the history focus.
    pub(crate) fn compare_history_version_with_focus(&mut self, index: usize) {
        if !self.can_compare_history_version_with_focus(index) {
            return;
        }
        let Some(entry) = self
            .history_versions
            .as_ref()
            .and_then(|rail| rail.entries.get(index))
            .cloned()
        else {
            return;
        };
        let focus = self.history.focus();
        self.start_compare_sides(
            side_from_revision(&entry.revision),
            side_from_revision(&focus),
        );
    }

    /// Open Compare with explicit sides, cancelling any pending default resolution.
    fn start_compare_sides(&mut self, from: DiffSide, to: DiffSide) {
        self.open_diff();
        self.diff.resolve_default = false;
        self.diff.default_generation += 1;
        self.diff.from = from;
        self.diff.to = to;
        self.diff.text = None;
        self.diff.text_generation += 1;
        background::start_diff_compute(self);
    }

    /// Affected paths in the current history range, metadata only.
    pub(crate) fn history_paths(&self) -> Rc<Vec<crate::history_view::HistoryPath>> {
        self.history.range_paths(&self.history.dag())
    }

    /// Select and reveal the node behind one affected path, then open its lazy
    /// text-diff viewer. The history cursor is untouched.
    pub(crate) fn select_history_path(&mut self, path: &str) {
        let Some(entry) = self
            .history_paths()
            .iter()
            .find(|entry| entry.path == path)
            .cloned()
        else {
            return;
        };
        let next_expansion = self.model.as_ref().map(|model| {
            let base = self.expansion.clone();
            let mut targets = BTreeSet::new();
            targets.insert(entry.node.clone());
            crate::expansion::reveal_for_search(model, &base, &targets)
        });
        if let Some(next) = next_expansion {
            self.expansion = next;
        }
        self.rebuild_layout();
        let order = crate::ui::selectable_order(self);
        if order.iter().any(|candidate| candidate == &entry.node) {
            self.selection.select_only(&entry.node, &order);
            self.graph.focused = Some(entry.node.clone());
        }
        background::start_diff_text(self, &entry.node, &entry.path, &entry.path);
        self.refresh_rationale_cache();
    }

    /// Collapse or expand the persistent history panel.
    pub(crate) fn toggle_history_panel(&mut self) {
        self.history.toggle_collapsed();
    }

    /// Select a branch (and its head) in the history panel.
    pub(crate) fn select_history_branch(&mut self, branch: &str, head: &str) {
        if self.history.select_branch(branch, head) {
            self.apply_history_focus();
        }
    }

    /// Auto-select the initial branch from the first async listing without
    /// recentring the graph underneath the user.
    pub(crate) fn select_history_branch_initial(&mut self, branch: &str, head: &str) {
        if self.history.select_branch(branch, head) {
            self.apply_history_focus_with_follow(false);
        }
    }

    /// Move the history focus to one revision and apply its lens.
    pub(crate) fn focus_history_revision(&mut self, branch: &str, revision: &str) {
        if self.history.focus_revision(branch, revision) {
            self.apply_history_focus();
        }
    }

    /// Return the history focus to the working tree and drop the temporary reveal.
    pub(crate) fn focus_history_working_tree(&mut self) {
        if let Some(branch) = self.history.selection().primary().map(str::to_string) {
            self.history.focus_working_tree(&branch);
        }
        self.apply_history_focus();
    }

    /// Step the primary replay focus to the previous revision position.
    pub(crate) fn history_previous_change(&mut self) {
        if self.replay.step_primary_focus(-1) {
            self.replay_changed();
        }
    }

    /// Step the primary replay focus to the next revision position.
    pub(crate) fn history_next_change(&mut self) {
        if self.replay.step_primary_focus(1) {
            self.replay_changed();
        }
    }

    /// Pin an anchor at the focus' first parent, or clear the pinned anchor.
    pub(crate) fn toggle_history_anchor(&mut self) {
        let Some(branch) = self.history.selection().primary().map(str::to_string) else {
            return;
        };
        let anchored = self
            .history
            .selection()
            .cursor(&branch)
            .and_then(|cursor| cursor.anchor())
            .is_some();
        if anchored {
            self.history.clear_anchor(&branch);
        } else {
            let anchor = match self.history.focus() {
                RevisionId::Commit(revision) => self
                    .history
                    .dag()
                    .parents(&revision)
                    .and_then(|parents| parents.first().cloned())
                    .map(|id| RevisionId::commit(&id)),
                RevisionId::WorkingTree => self
                    .history
                    .selection()
                    .cursor(&branch)
                    .map(|cursor| cursor.head())
                    .filter(|head| !head.is_empty())
                    .map(RevisionId::commit),
            };
            if let Some(anchor) = anchor {
                self.history.set_anchor(&branch, anchor);
            }
        }
        self.apply_history_focus();
    }

    /// Toggle whether the panel follows the primary cursor.
    pub(crate) fn toggle_history_follow(&mut self) {
        self.history.toggle_follow();
        if self.history.follows() {
            self.follow_history_focus();
        }
    }

    /// Toggle layer markers. Presentation only.
    pub(crate) fn toggle_history_layers(&mut self) {
        self.history.toggle_layers();
    }

    /// Toggle origin/provenance labels. Presentation only.
    pub(crate) fn toggle_history_origins(&mut self) {
        self.history.toggle_origins();
    }

    /// Open or close the history branch picker.
    pub(crate) fn toggle_history_branch_picker(&mut self) {
        self.history.toggle_branch_picker();
    }

    /// Clear the branch filter and its input, restoring every branch.
    pub(crate) fn clear_history_branch_filter(&mut self) {
        self.history.set_branch_filter("");
        self.history_branch_edit.clear();
    }

    /// The node the history lens most wants on screen.
    pub(crate) fn history_follow_target(&self) -> Option<String> {
        let marked = self
            .active_result()
            .and_then(|result| {
                result.marks.keys().find(|id| {
                    self.model
                        .as_ref()
                        .is_some_and(|model| model.nodes.contains_key(*id))
                })
            })
            .cloned();
        marked.or_else(|| self.selection.primary().map(str::to_string))
    }

    /// Keep the focused/change node centred while follow is on.
    pub(crate) fn follow_history_focus(&mut self) -> bool {
        if !self.history.follows() {
            return false;
        }
        let Some(pane) = self.graph.pane_size else {
            return false;
        };
        let Some(target) = self.history_follow_target() else {
            return false;
        };
        let Some(layout) = self.layout.as_ref() else {
            return false;
        };
        let Some(rect) = layout
            .cards
            .iter()
            .find(|card| card.id == target)
            .map(|card| card.rect)
        else {
            return false;
        };
        let base = self.camera_viewport(pane);
        let centred = base.centred_on(&rect, pane);
        self.set_camera(centred);
        true
    }

    // -- replay selection and accumulated diff ----------------------------

    /// Rebuild the raw listing's selection from the current listing, keeping
    /// selected branches and their focus where they still exist.
    pub(crate) fn reconcile_replay_selection(&mut self) {
        let dag = self.history.dag();
        let entries = self.history_entries.clone();
        let refs = self.history_refs.clone();
        let heads = self.history_heads.clone();
        if self.replay.primary().is_none() {
            self.replay = ReplaySelection::from_listing(&entries, &refs, &dag);
            return;
        }
        let selected: Vec<String> = self
            .replay
            .selected_branches()
            .into_iter()
            .map(str::to_string)
            .collect();
        let old = self.replay.clone();
        let mut next = ReplaySelection::new();
        for branch in selected {
            if !heads.iter().any(|head| head.branch == branch) {
                continue;
            }
            if next.toggle_branch(&branch, &heads, &entries, &refs, &dag) {
                if let Some(old_track) = old.track(&branch) {
                    if let Some(track) = next.track_mut(&branch) {
                        if track.positions.contains(&old_track.focus) {
                            track.focus = old_track.focus.clone();
                        }
                    }
                }
            }
        }
        if next.primary().is_none() {
            next = ReplaySelection::from_listing(&entries, &refs, &dag);
        }
        self.replay = next;
    }

    /// Recompute the cached accumulated view and display model from the
    /// current selection plus whatever per-branch results are cached.
    pub(crate) fn sync_replay_state(&mut self) {
        let mut results: BTreeMap<String, Rc<DiffResult>> = BTreeMap::new();
        let tracks: Vec<(String, DiffSide, DiffSide)> = self
            .replay
            .merge_order()
            .iter()
            .map(|track| {
                let range = track.range();
                (track.branch.clone(), range.0, range.1)
            })
            .collect();
        for (branch, from, to) in &tracks {
            if let Some(cached) = self
                .replay_results
                .get(branch)
                .and_then(|map| map.get(&(from.clone(), to.clone())))
            {
                results.insert(branch.clone(), cached.clone());
            }
        }
        let primary_present = self
            .replay
            .primary_track()
            .is_some_and(|track| results.contains_key(&track.branch));
        let new_accumulated = if primary_present {
            Some(AccumulatedView::from_results_rc(&self.replay, &results))
        } else {
            None
        };
        let new_display = if let (Some(accumulated), Some(model)) = (&new_accumulated, &self.model) {
            let vcs = model.vcs;
            let primary = self.replay.primary_track();
            let primary_result = primary.and_then(|track| results.get(&track.branch));
            let base_model = match (primary, primary_result) {
                (Some(track), Some(result)) => {
                    if track.is_working_tree_focus() {
                        Some(model.clone())
                    } else {
                        Some(Model::from_snapshot(
                            &self.root,
                            &result.to_snapshot,
                            vcs,
                        ))
                    }
                }
                _ => None,
            };
            base_model.map(|base| {
                let mut snapshots: Vec<&deccy::diff::Snapshot> = Vec::new();
                let mut seen: BTreeSet<DiffSide> = BTreeSet::new();
                for side in &accumulated.removed_sides {
                    if !seen.insert(side.clone()) {
                        continue;
                    }
                    if let Some(result) = results.values().find(|result| {
                        result.from == *side
                            && result.marks.values().any(|mark| {
                                *mark == crate::diff_engine::Mark::Removed
                            })
                    }) {
                        snapshots.push(&result.from_snapshot);
                    }
                }
                if snapshots.is_empty() {
                    base
                } else {
                    crate::model::with_removed_snapshots(&base, &snapshots)
                }
            })
        } else {
            None
        };
        if new_accumulated != self.accumulated
            || new_display.as_ref() != self.history_display_model.as_ref()
        {
            self.accumulated = new_accumulated;
            self.history_display_model = new_display;
            self.touch_active_model();
            self.touch_overlay();
        }
        self.update_history_reveal();
    }

    /// Keep the temporary history reveal in step with the accumulated marks:
    /// path expansions reveal the changed nodes' ancestors, never the whole
    /// snapshot. The reveal is recomputed fresh from the current base expansion
    /// and current marks/focus, so switching focus or branches cannot leak an
    /// old reveal into a view where those nodes are no longer needed.
    fn update_history_reveal(&mut self) {
        if self.diff.open {
            return;
        }
        let targets: BTreeSet<String> = match &self.accumulated {
            Some(accumulated) if !accumulated.marks.is_empty() => {
                accumulated.marks.keys().cloned().collect()
            }
            _ => BTreeSet::new(),
        };
        let mut next = BTreeSet::new();
        if !targets.is_empty() {
            if let Some(model) = self.active_model() {
                let revealed =
                    crate::expansion::reveal_for_search(model, &self.expansion, &targets);
                for id in revealed.expanded() {
                    if !self.expansion.is_expanded(id) {
                        next.insert(id.clone());
                    }
                }
            }
        } else if !self.shows_working_tree() {
            // A historical range with no marks can still be scrubbed between
            // revisions on the same branch; keep only root-level reveals that
            // remain valid roots in the displayed snapshot so scrubbing does
            // not drop the ancestor level an existing focus showed, while
            // deeper stale reveals are dropped rather than leaking.
            let Some(model) = self.active_model() else {
                // The historical snapshot is still landing; keep the previous
                // reveal until the new model can be recomputed against.
                return;
            };
            let roots = crate::expansion::root_decisions(model);
            for id in &self.history_auto {
                if roots.contains(id) && !self.expansion.is_expanded(id) {
                    next.insert(id.clone());
                }
            }
        }
        // Collapse overrides only apply while the card is still auto-revealed.
        let collapsed: BTreeSet<String> = self
            .history_collapsed
            .iter()
            .filter(|id| next.contains(*id) && !self.expansion.is_expanded(id))
            .cloned()
            .collect();
        self.set_history_reveal_state(next, collapsed);
    }

    /// React to any replay selection/focus/base change: refresh caches, graph
    /// layout and schedule any missing range computes.
    pub(crate) fn replay_changed(&mut self) {
        let had_state = self.replay.primary().is_some()
            || self.accumulated.is_some()
            || self.history_display_model.is_some();
        self.sync_replay_state();
        let has_state = self.replay.primary().is_some()
            || self.accumulated.is_some()
            || self.history_display_model.is_some();
        if !had_state && !has_state {
            return;
        }
        self.touch_active_model();
        self.rebuild_layout();
        background::start_accumulated(self);
    }

    /// The branch a branch-head press should act on.
    pub(crate) fn press_replay_branch(&mut self, branch: &str) {
        let dag = self.history.dag();
        let entries = self.history_entries.clone();
        let refs = self.history_refs.clone();
        let heads = self.history_heads.clone();
        let current = ReplaySelection::current_branch_label(&entries, &refs);
        let selected = self.replay.is_selected(branch);
        let primary = self.replay.primary() == Some(branch);
        let mut changed = false;
        if !selected {
            changed = self.replay.toggle_branch(branch, &heads, &entries, &refs, &dag);
        } else if primary {
            let count = self.replay.selected_branches().len();
            if count > 1 {
                changed = self.replay.toggle_branch(branch, &heads, &entries, &refs, &dag);
            }
        } else if current.as_deref() == Some(branch) {
            changed = self.replay.promote_branch(branch);
        } else {
            changed = self.replay.toggle_branch(branch, &heads, &entries, &refs, &dag);
        }
        if changed {
            self.replay_changed();
        }
    }

    /// Focus the primary branch on a clicked revision row.
    pub(crate) fn click_replay_row(&mut self, revision: &str) {
        let Some(branch) = self.replay.primary().map(str::to_string) else {
            return;
        };
        if self
            .replay
            .set_focus(&branch, RevisionId::commit(revision))
        {
            self.replay_changed();
        }
    }

    /// Focus the primary branch on the working-tree pseudo row.
    pub(crate) fn click_replay_worktree_row(&mut self) {
        let Some(branch) = self.replay.primary().map(str::to_string) else {
            return;
        };
        if self
            .replay
            .set_focus(&branch, RevisionId::WorkingTree)
        {
            self.replay_changed();
            return;
        }
        let entries = self.history_entries.clone();
        let refs = self.history_refs.clone();
        let heads = self.history_heads.clone();
        let dag = self.history.dag();
        if let Some(current) = ReplaySelection::current_branch_label(&entries, &refs) {
            if !self.replay.is_selected(&current) {
                self.replay
                    .toggle_branch(&current, &heads, &entries, &refs, &dag);
            } else {
                self.replay.promote_branch(&current);
            }
            if self
                .replay
                .set_focus(&current, RevisionId::WorkingTree)
            {
                self.replay_changed();
            }
        }
    }

    /// Secondary-click on a revision row: lift the primary branch's base to it.
    pub(crate) fn set_replay_base_at(&mut self, revision: &str) {
        let Some(branch) = self.replay.primary().map(str::to_string) else {
            return;
        };
        let dag = self.history.dag();
        if self.replay.set_base(&branch, revision, &dag) {
            self.replay_changed();
        }
    }

    /// Reset the primary branch's base to its fork/base root.
    pub(crate) fn reset_replay_base(&mut self) {
        let Some(branch) = self.replay.primary().map(str::to_string) else {
            return;
        };
        let dag = self.history.dag();
        let other_heads: Vec<String> = self
            .history_heads
            .iter()
            .filter(|head| head.branch != branch)
            .map(|head| head.revision.clone())
            .collect();
        if self.replay.reset_base(&branch, &other_heads, &dag) {
            self.replay_changed();
        }
    }

    /// Return to the current branch's working tree and clear read-only scope.
    pub(crate) fn return_to_working_tree(&mut self) {
        let entries = self.history_entries.clone();
        let refs = self.history_refs.clone();
        let heads = self.history_heads.clone();
        let dag = self.history.dag();
        let current = ReplaySelection::current_branch_label(&entries, &refs);
        let branch = if let Some(current) = current {
            if !self.replay.is_selected(&current) {
                self.replay
                    .toggle_branch(&current, &heads, &entries, &refs, &dag);
            } else {
                self.replay.promote_branch(&current);
            }
            Some(current)
        } else {
            self.replay.primary().map(str::to_string)
        };
        if let Some(branch) = branch {
            if self
                .replay
                .set_focus(&branch, RevisionId::WorkingTree)
            {
                self.replay_changed();
            }
        }
    }

    /// The primary track's primary branch base override state.
    pub(crate) fn replay_base_overridden(&self) -> bool {
        self.replay
            .primary_track()
            .is_some_and(|track| track.base_overridden)
    }

    /// Retired single-edge lens answer path (kept as a no-op for old callers).
    pub(crate) fn apply_history_lens_answer(
        &mut self,
        _generation: u64,
        _outcome: Result<DiffResult, String>,
    ) {
    }

    /// Compatibility shim for older call sites; the replay selection owns focus
    /// and the accumulated diff now.
    pub(crate) fn apply_history_focus(&mut self) {
        self.replay_changed();
    }

    fn apply_history_focus_with_follow(&mut self, _follow: bool) {
        self.replay_changed();
    }

    /// Recompute the history display model (normal view uses the replay sync).
    pub(crate) fn refresh_history_display(&mut self) {
        self.sync_replay_state();
    }

    /// The version stack of the selected conflict, when conflict mode owns the
    /// left slot and a document is loaded. Compare wins over the conflict left
    /// slot so it never exposes a takeable stack.
    pub(crate) fn conflict_stack(&self) -> Option<crate::conflicts::ConflictStack> {
        if self.diff.open || !self.panels.conflict_mode {
            return None;
        }
        let document = self.conflicts.document.as_ref()?;
        let selected_row = self
            .conflicts
            .selected
            .and_then(|index| match &self.conflicts.state {
                ConflictState::Ready(rows) => rows.get(index),
                _ => None,
            });
        Some(match selected_row {
            Some(row) => crate::conflicts::ConflictStack::for_row(row, document),
            None => crate::conflicts::ConflictStack::from_document(document),
        })
    }

    /// Whether taking one conflict version is allowed now: conflict mode with a
    /// loaded document, and only for a side (never the base).
    pub(crate) fn can_take_conflict_version(&self, version: usize) -> bool {
        self.conflict_stack()
            .is_some_and(|stack| stack.takeable().contains(&version))
    }

    /// Take one conflict version through the existing guarded resolution path.
    pub(crate) fn take_conflict_version(&mut self, version: usize) -> bool {
        if !self.can_take_conflict_version(version) {
            return false;
        }
        let Some(side) = self
            .conflict_stack()
            .and_then(|stack| stack.side_index(version))
        else {
            return false;
        };
        if self.conflicts.resolving {
            return false;
        }
        background::start_conflict_resolve(self, background::ResolveRequest::TakeSide(side));
        true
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
        self.touch_active_model();
        self.touch_overlay();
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
        self.touch_active_model();
        self.sync_replay_state();
        self.touch_active_model();
        self.touch_overlay();
        self.rebuild_layout();
        background::start_accumulated(self);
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

    /// Close the history lens' centre text-diff viewer only.
    pub(crate) fn close_history_text(&mut self) {
        if self.history_text.is_some() {
            self.history_text = None;
            self.history_text_generation += 1;
            self.diff_text_latest.cancel();
        }
    }

    /// Close whichever centre text-diff viewer is currently on top.
    pub(crate) fn close_active_text(&mut self) {
        if self.diff.open {
            self.close_diff_text();
        } else {
            self.close_history_text();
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
