//! The window skeleton: chrome, rails, the graph pane and a refusal empty state.
//! Detail panels and actions arrive in later steps.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui::component::button::{Button, ButtonVariants as _};
use gpui::component::input::{InputEvent, InputState, TextareaState};
use gpui::component::label::Label;
use gpui::component::resizable::{h_resizable, resizable_panel, v_resizable, ResizableState};
use gpui::component::VirtualListScrollHandle;
use gpui::component::text::TextViewState;
use gpui::component::Sizable as _;
use gpui::component::WindowExt as _;
use gpui::prelude::*;
use gpui::*;

use crate::actions::{self, Action, Run};
use crate::agent_run::{AgentEvent, AgentLog, AgentSession};
use crate::agent_ui::{self, AgentNodeRow, AgentStatus, QuitDecision};
use crate::diff_engine;
use crate::diff_view::{DiffState, HistoryTooltip, TextDiffState};
use crate::graph_pane::{self, CanvasCacheKey, CanvasDraws, Viewport};
use crate::history::{CacheStatus, RevealConfig as HistoryRevealConfig};
use crate::history_view::{
    HistoryListing, HistoryPath, HistoryRow, HistoryVersionEntry, HistoryVersions, HistoryView,
    StackInfo,
};
use crate::layout::{self, Layout};
use crate::model::{LoadError, Model};
#[cfg(test)]
use crate::model::Level;
use crate::panels::{self, DetailTab, DrawerTab, Filters, SearchState};
use crate::revisions;
use crate::selection::Selection;
use crate::settings::{self, GroupLayout};
use crate::terminal;
use crate::theme;
use crate::watch::{self, debounce_interval};

gpui::actions!(deccy_gui, [Quit, SaveEditor, CloseEditor, ToggleWrap]);

pub(crate) const AGENT_QUIT_NOTICE: &str = "agent running — ⌘q again to quit";

pub(crate) struct AgentComposer {
    pub(crate) note: Entity<TextareaState>,
    pub(crate) error: Option<String>,
    pub(crate) _sub: Option<Subscription>,
}

/// Everything that can change the graph arrangement, and nothing that
/// merely changes visibility (expansion / search / diff never enter it).
/// When the key is unchanged the cached full arrangement is reused and
/// visibility changes only filter it; when any part changes the full
/// arrangement is recomputed once.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ArrangementKey {
    group_by_type: bool,
    group_layout: GroupLayout,
    hide_connectors: bool,
    /// Flow-mode manual centres (bit patterns, in id order); empty when grouped.
    positions: Vec<(String, u32, u32)>,
    /// `(id, kind, kind_type)` per node, in id order.
    nodes: Vec<(String, String, String)>,
    ghosts: Vec<String>,
    /// `(from, to, stale, unpinned, dangling, cycle)` per edge, in model order.
    edges: Vec<(String, String, bool, bool, bool, bool)>,
}

/// Inputs that can change per-card dimming, hashed by cheap equality/key
/// fields so `dim_level` reuses one neighbourhood/search computation per frame
/// instead of rebuilding the expansion graph for every card and edge.
#[derive(Debug, Clone, PartialEq, Eq)]
struct DimCacheKey {
    model: usize,
    layout_rev: u64,
    expansion_rev: u64,
    hide_connectors: bool,
    selection: Selection,
    search_query: String,
    filters: Filters,
    diff_overlay: bool,
    diff_result_ptr: usize,
    diff_generation: u64,
}

/// Cached visible order for one `(model, expansion, hide_connectors)` tuple.
struct VisibleOrderCache {
    model_order: usize,
    model_order_len: usize,
    model_edges: usize,
    model_edges_len: usize,
    expansion_rev: u64,
    hide_connectors: bool,
    history_auto: BTreeSet<String>,
    order: Vec<String>,
}

pub(crate) struct DimCache {
    pub(crate) selected_ids: Vec<String>,
    pub(crate) neighbourhood: Option<BTreeSet<String>>,
    pub(crate) search: Option<BTreeSet<String>>,
}

pub struct AppView {
    pub(crate) root: PathBuf,
    pub(crate) deccy_bin: Option<PathBuf>,
    pub(crate) action_task: Option<Task<()>>,
    pub(crate) agent_composer: Option<AgentComposer>,
    pub(crate) agent_quit_armed: bool,
    pub(crate) agent_session: Option<AgentSession>,
    pub(crate) agent_status: Option<AgentStatus>,
    pub(crate) agent_log: AgentLog,
    pub(crate) agent_command: Option<String>,
    pub(crate) agent_task: Option<Task<()>>,
    pub(crate) running: Option<String>,
    pub(crate) runs: Vec<Run>,
    pub(crate) drawer_open: bool,
    /// Visibility the shell state was last synced to, and the drawer size to restore.
    /// Toggles are detected in `render` so the programmatic resize is driven by the
    /// toggle rather than by a prepaint hook.
    pub(crate) shell_drawer_shown: bool,
    pub(crate) drawer_restore_size: f32,
    pub(crate) toast: Option<String>,
    pub(crate) toast_task: Option<Task<()>>,
    pub(crate) model: Option<Model>,
    error: Option<String>,
    pub(crate) watcher: Option<watch::Watcher>,
    pub(crate) watch_task: Option<Task<()>>,
    /// Set when the store had no `.deccy/nodes` yet; cleared by a successful reload.
    pub(crate) watch_failed: bool,
    pub(crate) reload_state: watch::ReloadState,
    pub(crate) load_task: Option<Task<()>>,
    pub(crate) layout: Option<Layout>,
    /// The full (all-nodes) arrangement for `ArrangementKey`, computed once
    /// per arrangement change; `layout` is it filtered to the visible set.
    pub(crate) full_layout: Option<(ArrangementKey, Layout)>,
    /// Bumped by every `rebuild_layout`, so the canvas-draws cache can tell a stale
    /// layout from a live one without comparing the whole layout.
    pub(crate) layout_rev: u64,
    /// Cached canvas draws for the last `CanvasCacheKey`; reused on a hit in `render_pane`.
    pub(crate) canvas_draws_cache: Option<(CanvasCacheKey, Arc<CanvasDraws>)>,
    /// Expandable decisions for the current arrangement, computed once per
    /// arrangement change and consulted by every card render/context menu.
    pub(crate) expandable: BTreeSet<String>,
    /// Per-frame selection/search cache backing `dim_level`/`search_ring`.
    dim_cache: RefCell<Option<(DimCacheKey, Rc<DimCache>)>>,
    /// Last visible node order, recomputed only when visibility inputs change.
    visible_order_cache: RefCell<Option<VisibleOrderCache>>,
    /// Number of `render` calls, for measuring redraw behaviour (Stage B instrumentation).
    pub(crate) render_count: usize,
    pub(crate) viewport: Viewport,
    pub(crate) selected: Option<String>,
    /// Extra selected ids and the shift-range anchor alongside the primary
    /// `selected`. Reconciled with direct assignments to `selected` on every read
    /// and mutation, so existing single-selection paths keep working.
    pub(crate) selection: Selection,
    /// Measured bounds of the graph pane surface, recorded on prepaint so scroll
    /// zoom can anchor on the pane-local cursor; `None` until the first paint.
    pub(crate) graph_pane_bounds: Option<Bounds<Pixels>>,
    pub(crate) drag: Option<(Point<Pixels>, (f32, f32))>,
    /// Manual card centres, kept across watcher reloads for ids that still exist.
    pub(crate) positions: BTreeMap<String, (f32, f32)>,
    pub(crate) card_drag: Option<graph_pane::CardDrag>,
    /// In-progress platform-drag marquee selection in graph-pane-local coordinates.
    pub(crate) marquee: Option<graph_pane::Marquee>,
    pub(crate) fit_pending: bool,
    /// Deferred first-fit re-checks already scheduled for this layout.
    pub(crate) fit_deferrals: usize,
    /// The pending fit was asked for by a state change rather than by a render: it lands on
    /// the frame after that change is painted, so the frame that shows the new graph does not
    /// also move the viewport under it.
    pub(crate) fit_hold: bool,
    pub(crate) filters: Filters,
    pub(crate) filters_open: bool,
    pub(crate) actions_open: bool,
    pub(crate) hide_connectors: bool,
    pub(crate) expansion: crate::expansion::ExpansionState,
    pub(crate) pre_search_expansion: Option<crate::expansion::ExpansionState>,
    pub(crate) group_by_type: bool,
    pub(crate) group_layout: GroupLayout,
    pub(crate) settings: crate::settings::Settings,
    pub(crate) settings_open: bool,
    /// Single-line input backing the settings dialog's agent command field.
    pub(crate) settings_command_input: Option<Entity<InputState>>,
    /// Inline parse/validation error shown beneath the settings agent command field.
    pub(crate) settings_command_error: Option<String>,
    /// Kept alive so `InputEvent`s from the settings command input keep driving saves.
    settings_command_sub: Option<Subscription>,
    pub(crate) search: SearchState,
    /// Single-line component input backing the toolbar's search query.
    pub(crate) search_input: Entity<InputState>,
    /// Kept alive so `InputEvent`s keep driving `search` and the graph.
    pub(crate) search_sub: Option<Subscription>,
    /// Single-line component input backing the history branch filter.
    pub(crate) branch_filter_input: Entity<InputState>,
    /// Kept alive so branch-filter edits keep driving the history panel.
    branch_filter_sub: Option<Subscription>,
    pub(crate) detail_tab: DetailTab,
    /// Measured layout of the two horizontal panes, owned by the resizable group.
    pub(crate) panes: Entity<ResizableState>,
    /// Measured layout of the centre group and the drawer.
    pub(crate) shell: Entity<ResizableState>,
    /// Measured layout of the diff left pane's vertical history/changelist split.
    pub(crate) diff_split: Entity<ResizableState>,
    /// Persistent scroll handle for the diff history virtual list (Stage D1):
    /// `v_virtual_list` mints a fresh handle per call, so the history scroll
    /// position lives here across repaints.
    pub(crate) history_scroll: VirtualListScrollHandle,
    /// The history row under the pointer, shown as a transient title+ids tooltip.
    pub(crate) history_hover: Option<HistoryTooltip>,
    /// The history row whose tooltip was pinned by a click; it survives pointer leave,
    /// repaints and recomputes until dismissed.
    pub(crate) history_pin: Option<HistoryTooltip>,
    /// Set by a history row's mouse-down so the root press handler knows not to
    /// dismiss the pin before the row's click toggles it.
    pub(crate) history_row_press: bool,
    /// The text-diff cache key the centre viewer is showing, if any.
    pub(crate) diff_text_viewer: Option<String>,
    /// Whether the centre text-diff viewer soft-wraps long lines instead of scrolling
    /// horizontally. Toggled by the viewer's `wrap off`/`wrap on` button and `alt-z`.
    pub(crate) diff_text_wrap: bool,
    /// Whether the panes group was last synced with the diff left panel mounted, and the
    /// left width to restore when it returns.
    pub(crate) panes_left_shown: bool,
    pub(crate) left_restore_size: f32,
    pub(crate) centre_restore_size: f32,
    pub(crate) rail_restore_size: f32,
    /// Whether the right rail panel was last shown (it follows the selection), so a
    /// visibility flip can re-drive the panes state like the drawer/diff syncs do.
    pub(crate) rail_shown: bool,
    /// Diff mode only: the left width to re-drive on the frame after the
    /// rail's deferred resize has painted (see the rail-flip block in
    /// `render`). Set when the rail opens, consumed by the next render.
    pub(crate) left_resize_after_rail: Option<f32>,
    pub(crate) prose: Option<String>,
    pub(crate) prose_view: Option<ProseView>,
    pub(crate) prose_error: Option<String>,
    pub(crate) notice: Option<String>,
    pub(crate) terminal: Option<terminal::Session>,
    pub(crate) terminal_error: Option<String>,
    pub(crate) terminal_exited: bool,
    pub(crate) terminal_focused: bool,
    /// gpui code editor replacing the graph pane; `None` shows the graph.
    pub(crate) editor: Option<crate::editor::Session>,
    pub(crate) editor_sub: Option<Subscription>,
    /// Set when focus should return to gpui after an editor closes.
    pub(crate) editor_focus: bool,
    pub(crate) terminal_scroll: usize,
    pub(crate) terminal_scroll_rem: f32,
    pub(crate) terminal_size: Option<terminal::Size>,
    pub(crate) terminal_selection: Option<terminal::TermSelection>,
    pub(crate) terminal_pane_origin: (f32, f32),
    pub(crate) terminal_task: Option<Task<()>>,
    pub(crate) drawer_tab: DrawerTab,
    pub(crate) focus: FocusHandle,
    /// Diff mode: the pending or answered comparison, `None` while diff mode is off.
    pub(crate) diff: Option<DiffState>,
    /// The in-flight diff compute; `close_diff` drops it.
    pub(crate) diff_task: Option<Task<()>>,
    /// The one text-diff load currently in flight; `close_diff` drops it.
    pub(crate) diff_text_task: Option<Task<()>>,
    /// The cache key that load belongs to, so a late answer from a dropped load writes nothing.
    pub(crate) diff_text_key: Option<String>,
    /// Keys waiting behind the in-flight load, oldest first; no load is ever cancelled for a
    /// newer toggle.
    pub(crate) diff_text_queue: VecDeque<String>,
    /// Coalescing state for diff recomputes, mirroring `reload_state`.
    pub(crate) diff_reload: watch::ReloadState,
    /// The in-flight revision listing behind the history half.
    pub(crate) diff_revisions_task: Option<Task<()>>,
    /// The persistent history panel: branch cursors, listing and change cache.
    pub(crate) history: HistoryView,
    /// The history lens' own comparison state; Compare keeps `diff`.
    pub(crate) history_lens: Option<DiffState>,
    /// In-flight history lens compute.
    pub(crate) history_lens_task: Option<Task<()>>,
    /// The history cache request the current lens is waiting on, if any.
    pub(crate) history_request: Option<crate::history::RequestId>,
    /// The one in-flight prefetch of an anchored range: its generation token and task.
    pub(crate) history_range_task: Option<(crate::history::RequestId, Task<()>)>,
    /// Monotonic generation for history lens computes: a lens from an older
    /// focus can never accept an answer into a newer one.
    pub(crate) history_lens_serial: u64,
    /// Temporary ancestor paths revealed by the history focus.
    pub(crate) history_auto: BTreeSet<String>,
    /// In-flight history listing.
    pub(crate) history_task: Option<Task<()>>,
    /// The Versions rail opened from a node's history stack.
    pub(crate) history_versions: Option<crate::history_view::HistoryVersions>,
    /// The refusal text this diff state last wrote into `notice`, so a later successful
    /// recompute clears only the notice it wrote itself.
    diff_refusal: Option<String>,
    /// The working-tree model while an augmented projection is displayed.
    pub(crate) base_model: Option<Model>,
    /// A user-initiated compute should refit when it lands.
    pub(crate) diff_refit: bool,
    /// Conflict mode state (Stage 3): the left list and centre workspace.
    pub(crate) conflict_view: crate::conflict_view::ConflictView,
}

/// A parsed rationale, rebuilt only when its path or source text changes.
pub(crate) struct ProseView {
    pub(crate) path: PathBuf,
    pub(crate) source: String,
    pub(crate) state: Entity<TextViewState>,
}

/// Clamp a panel's preferred minimum to the space its group actually has.
fn available_min(preferred: f32, available: f32) -> f32 {
    preferred.min(available.max(0.))
}

fn visible_order_from(model: &Model, visible: &BTreeSet<String>) -> Vec<String> {
    model
        .order
        .iter()
        .filter(|id| visible.contains(*id) && model.nodes.contains_key(*id))
        .cloned()
        .collect()
}

/// Which side the canvas is showing: the working tree, or a revision (its label).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Basis {
    WorkingTree,
    Revision(String),
}

/// A history revision as a diff side; the working-tree pseudo revision keeps its name.
fn history_diff_side(revision: &crate::history::RevisionId) -> diff_engine::DiffSide {
    match revision {
        crate::history::RevisionId::Commit(id) => diff_engine::DiffSide::Revision(id.clone()),
        crate::history::RevisionId::WorkingTree => diff_engine::DiffSide::WorkingTree,
    }
}

/// The revision id behind one diff side; the working tree keeps its pseudo id.
fn history_revision_id(side: &diff_engine::DiffSide) -> crate::history::RevisionId {
    match side {
        diff_engine::DiffSide::Revision(id) => crate::history::RevisionId::commit(id),
        diff_engine::DiffSide::WorkingTree => crate::history::RevisionId::WorkingTree,
    }
}

/// Project a listed timeline into panel rows, naming each row with a real ref.
///
/// A row keeps its own ref when it has one (the current ref wins for the
/// working-copy entry); otherwise it inherits the first child's name, so an
/// unreferenced ancestor still groups under the line that reaches it. The
/// working-tree entry stays distinct when no ref names it at all.
fn history_rows(
    entries: &[revisions::HistoryEntry],
    refs: &[revisions::HistoryRef],
) -> Vec<HistoryRow> {
    let mut by_revision: BTreeMap<&str, Vec<&revisions::HistoryRef>> = BTreeMap::new();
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

/// Fold an answered history lens into a cache layer. The layer's edge is the
/// exact `from -> to` the lens asked for, so the cache and the visible lens can
/// never disagree about which revision an answer belongs to.
fn history_layer(
    lens: &DiffState,
    result: &diff_engine::DiffResult,
) -> Option<crate::history::ChangeLayer> {
    let from = history_revision_id(&lens.request.from);
    let to = history_revision_id(&lens.request.to);
    let edge = crate::history::EdgeKey::new(from, to.clone());
    let mut layer = crate::history::ChangeLayer::new(edge, to);
    for (node, mark) in &result.marks {
        let kind = match mark {
            diff_engine::Mark::Added => crate::history::ChangeKind::Added,
            diff_engine::Mark::Removed => crate::history::ChangeKind::Removed,
            diff_engine::Mark::Changed => crate::history::ChangeKind::Changed,
        };
        layer.record(node, kind, "", "");
    }
    Some(layer)
}

/// Fold a computed range edge into a cache layer. The layer's edge is the exact
/// `parent -> child` that was computed, and its versions carry the answered
/// digest and a display path so stacks and affected paths stay meaningful.
fn layer_from_result(
    edge: &crate::history::EdgeKey,
    result: &diff_engine::DiffResult,
) -> crate::history::ChangeLayer {
    let mut layer = crate::history::ChangeLayer::new(edge.clone(), edge.child().clone());
    for (node, mark) in &result.marks {
        let kind = match mark {
            diff_engine::Mark::Added => crate::history::ChangeKind::Added,
            diff_engine::Mark::Removed => crate::history::ChangeKind::Removed,
            diff_engine::Mark::Changed => crate::history::ChangeKind::Changed,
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

/// What one text-diff load has to read: two prose byte strings, or one claim path on two sides.
enum TextLoad {
    /// The two rationale byte strings the answered comparison already holds.
    Prose { from: Vec<u8>, to: Vec<u8> },
    /// One claimed path, read on both sides of the request the comparison answered.
    Claim {
        root: PathBuf,
        path_var: std::ffi::OsString,
        from: diff_engine::DiffSide,
        to: diff_engine::DiffSide,
        path: String,
    },
}

/// The load one cache key asks for; `None` names no side the comparison holds.
///
/// A prose key reads the two rationale byte strings the answered comparison already holds, so
/// nothing is opened; a claim key names a path, and both sides of the answered comparison are
/// read through the capped reader the Diff tab's size ceiling lives in.
fn text_load(
    key: &str,
    result: Option<&diff_engine::DiffResult>,
    root: PathBuf,
    path_var: std::ffi::OsString,
) -> Option<TextLoad> {
    if let Some(id) = key.strip_prefix("prose:") {
        let result = result?;
        let side = |snapshot: &deccy::diff::Snapshot| {
            snapshot
                .node(id)
                .and_then(|entry| entry.node.rationale.clone())
                .unwrap_or_default()
        };
        return Some(TextLoad::Prose {
            from: side(&result.from_snapshot),
            to: side(&result.to_snapshot),
        });
    }
    let (_id, path) = key.strip_prefix("claim:")?.split_once(':')?;
    // Read the claim from the comparison whose facts are on screen, not from the live
    // request: a pending side change updates `request` before its answer lands, and the
    // displayed result (basis, facts, removed cards) still belongs to `from`/`to` below.
    let result = result?;
    Some(TextLoad::Claim {
        root,
        path_var,
        from: result.from.clone(),
        to: result.to.clone(),
        path: path.to_string(),
    })
}

/// Read one text diff's two sides and diff them; a refusal travels verbatim into the state.
fn load_text_diff(load: TextLoad) -> TextDiffState {
    match load {
        TextLoad::Prose { from, to } => TextDiffState::Ready(diff_engine::text_diff_full(&from, &to)),
        TextLoad::Claim {
            root,
            path_var,
            from,
            to,
            path,
        } => {
            let cap = diff_engine::MAX_TEXT_BYTES as u64;
            let oracle = match deccy::vcs::open(&root, &path_var) {
                Ok(oracle) => oracle,
                Err(refusal) => return TextDiffState::Failed(refusal.to_string()),
            };
            let from_bytes = diff_engine::side_bytes_capped_or_absent(
                &root,
                oracle.as_ref(),
                &from,
                &path,
                cap,
            );
            let from_bytes = match from_bytes {
                Ok(Some(bytes)) => bytes,
                Ok(None) => Vec::new(),
                Err(text) => return TextDiffState::Failed(text),
            };
            let to_bytes = diff_engine::side_bytes_capped_or_absent(
                &root,
                oracle.as_ref(),
                &to,
                &path,
                cap,
            );
            let to_bytes = match to_bytes {
                Ok(Some(bytes)) => bytes,
                Ok(None) => Vec::new(),
                Err(text) => return TextDiffState::Failed(text),
            };
            TextDiffState::Ready(diff_engine::text_diff_full(&from_bytes, &to_bytes))
        }
    }
}

/// Which comparison owns the text-diff viewer's cache and in-flight load.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TextDiffOwner {
    /// The explicit Compare state in `AppView::diff`.
    Compare,
    /// The persistent history lens in `AppView::history_lens`.
    History,
}

impl AppView {
    pub fn new(
        root: PathBuf,
        deccy_bin_flag: Option<PathBuf>,
        window: &mut Window,
        cx: &mut App,
    ) -> Self {
        let name = root
            .file_name()
            .map(|value| value.to_string_lossy().into_owned())
            .unwrap_or_else(|| root.display().to_string());
        window.set_window_title(&format!("deccy-gui — {name}"));

        let (model, error) = match Model::load(&root) {
            Ok(model) => (Some(model), None),
            Err(failure) => (None, Some(failure.to_string())),
        };
        let path_dirs = std::env::var_os("PATH")
            .map(|value| std::env::split_paths(&value).collect::<Vec<_>>())
            .unwrap_or_default();
        let env_value = std::env::var_os("DECCY_BIN").map(PathBuf::from);
        let deccy_bin = actions::discover_binary(
            deccy_bin_flag,
            env_value,
            path_dirs.into_iter(),
        );
        // The plain projection is layout_with(...) on an empty position map; rebuild_layout
        // applies that same projection while honouring the session's visibility toggle.
        let focus = cx.focus_handle();
        let panes = cx.new(|_| ResizableState::default());
        let shell = cx.new(|_| ResizableState::default());
        let diff_split = cx.new(|_| ResizableState::default());
        let search_input = cx.new(|cx| InputState::new(window, cx).placeholder("search…"));
        let branch_filter_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("filter branches…"));
        window.focus(&focus, cx);
        cx.bind_keys([
            KeyBinding::new("cmd-q", Quit, None),
            // These belong to the editor: the terminal and the search field keep their keys.
            KeyBinding::new("cmd-s", SaveEditor, Some("Input")),
            KeyBinding::new("alt-z", ToggleWrap, Some("Input")),
            // The editor binds `escape` inside its own "Input" key context; binding it after
            // `gpui::init` wins the later-registration tie for that context.
            KeyBinding::new("escape", CloseEditor, Some("Input")),
        ]);
        let mut view = Self {
            root,
            deccy_bin,
            action_task: None,
            agent_composer: None,
            agent_quit_armed: false,
            agent_session: None,
            agent_status: None,
            agent_log: AgentLog::new(),
            agent_command: None,
            agent_task: None,
            running: None,
            runs: Vec::new(),
            drawer_open: false,
            shell_drawer_shown: false,
            drawer_restore_size: theme::DRAWER_H,
            toast: None,
            toast_task: None,
            model,
            error,
            watcher: None,
            watch_task: None,
            watch_failed: false,
            reload_state: watch::ReloadState::default(),
            load_task: None,
            fit_pending: false,
            fit_deferrals: 0,
            fit_hold: false,
            layout: None,
            full_layout: None,
            layout_rev: 0,
            canvas_draws_cache: None,
            expandable: BTreeSet::new(),
            dim_cache: RefCell::new(None),
            visible_order_cache: RefCell::new(None),
            render_count: 0,
            viewport: Viewport::new(),
            selected: None,
            selection: Selection::new(),
            graph_pane_bounds: None,
            drag: None,
            positions: BTreeMap::new(),
            card_drag: None,
            marquee: None,
            filters: Filters::default(),
            filters_open: false,
            actions_open: false,
            hide_connectors: false,
            expansion: crate::expansion::ExpansionState::new(),
            pre_search_expansion: None,
            group_by_type: true,
            group_layout: GroupLayout::Lanes,
            settings: crate::settings::Settings::default(),
            settings_open: false,
            settings_command_input: None,
            settings_command_error: None,
            settings_command_sub: None,
            search: SearchState::default(),
            search_input,
            search_sub: None,
            branch_filter_input,
            branch_filter_sub: None,
            detail_tab: DetailTab::default(),
            panes,
            shell,
            diff_split,
            history_scroll: VirtualListScrollHandle::new(),
            history_hover: None,
            history_pin: None,
            history_row_press: false,
            diff_text_viewer: None,
            diff_text_wrap: false,
            panes_left_shown: false,
            left_restore_size: theme::LEFT_W,
            centre_restore_size: 0.,
            rail_restore_size: theme::RIGHT_W,
            rail_shown: false,
            left_resize_after_rail: None,
            prose: None,
            prose_view: None,
            prose_error: None,
            notice: None,
            terminal: None,
            terminal_error: None,
            terminal_exited: false,
            terminal_focused: false,
            editor: None,
            editor_sub: None,
            editor_focus: false,
            terminal_scroll: 0,
            terminal_scroll_rem: 0.,
            terminal_size: None,
            terminal_selection: None,
            terminal_pane_origin: (0., 0.),
            terminal_task: None,
            drawer_tab: DrawerTab::default(),
            focus,
            diff: None,
            diff_task: None,
            diff_text_task: None,
            diff_text_key: None,
            diff_text_queue: VecDeque::new(),
            diff_reload: watch::ReloadState::default(),
            diff_revisions_task: None,
            history: HistoryView::new(),
            history_lens: None,
            history_lens_task: None,
            history_request: None,
            history_range_task: None,
            history_lens_serial: 0,
            history_auto: BTreeSet::new(),
            history_task: None,
            history_versions: None,
            diff_refusal: None,
            base_model: None,
            diff_refit: false,
            conflict_view: crate::conflict_view::ConflictView::default(),
        };
        let settings_path = settings::path(&view.root);
        view.apply_settings_to(&settings_path);
        view.rebuild_layout();
        view.fit_pending = view.layout.is_some();
        view
    }

    /// Load, merge and apply the store's settings; rewrite only when types were added.
    fn apply_settings_to(&mut self, settings_path: &Path) {
        let text = match std::fs::read_to_string(settings_path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => "{}".into(),
            Err(error) => {
                self.notice = Some(format!("could not read {}: {error}", settings_path.display()));
                "{}".into()
            }
        };
        let loaded = match settings::parse(&text) {
            Ok(loaded) => loaded,
            Err(error) => {
                self.notice = Some(format!("invalid {}: {error}", settings_path.display()));
                settings::Settings::default()
            }
        };
        let kinds: Vec<String> = self
            .model
            .as_ref()
            .into_iter()
            .flat_map(|model| model.nodes.values().map(|node| node.kind_type.clone()))
            .collect();
        let (merged, added) = settings::merge(loaded, kinds);
        self.settings = merged;
        self.hide_connectors = self.settings.hide_evaluation;
        self.group_by_type = self.settings.group_by_type;
        self.group_layout = self.settings.group_layout;
        if added {
            if let Some(parent) = settings_path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            if let Err(error) = std::fs::write(settings_path, settings::render(&self.settings)) {
                self.notice =
                    Some(format!("could not save {}: {error}", settings_path.display()));
            }
        }
    }

    /// Project the current model through the active layout contract. Grouped mode
    /// uses the by-type lanes (manual positions are preserved but ignored);
    /// flow mode uses layout_visible with those manual centres restored.
    /// The arrangement signature for `model` under the current mode: every
    /// input that can move a card (mode toggles, hide-connectors, flow
    /// manual positions, and the layout-relevant model facts), excluding
    /// visibility (expansion / search / diff).
    fn arrangement_key(&self, model: &Model) -> ArrangementKey {
        ArrangementKey {
            group_by_type: self.group_by_type,
            group_layout: self.group_layout,
            hide_connectors: self.hide_connectors,
            positions: if self.group_by_type {
                Vec::new()
            } else {
                self.positions
                    .iter()
                    .map(|(id, (x, y))| (id.clone(), x.to_bits(), y.to_bits()))
                    .collect()
            },
            nodes: model
                .nodes
                .values()
                .map(|node| {
                    (
                        node.id.clone(),
                        format!("{:?}", node.kind),
                        node.kind_type.clone(),
                    )
                })
                .collect(),
            ghosts: model.ghosts.keys().cloned().collect(),
            edges: model
                .edges
                .iter()
                .map(|edge| {
                    (
                        edge.from.clone(),
                        edge.to.clone(),
                        edge.stale,
                        edge.unpinned,
                        edge.dangling,
                        edge.cycle,
                    )
                })
                .collect(),
        }
    }

    pub(crate) fn rebuild_layout(&mut self) {
        self.layout_rev += 1;
        let Some(model) = self.model.as_ref() else {
            self.full_layout = None;
            self.layout = None;
            self.expandable.clear();
            *self.visible_order_cache.borrow_mut() = None;
            return;
        };
        // The history lens' temporary reveal composes over the user's base
        // expansion for this arrangement only; the base is never written.
        let expansion = self.expansion.union(&self.history_auto);
        let visible = crate::expansion::effective_visible_nodes(
            model,
            &expansion,
            self.hide_connectors,
            self.diff.is_some(),
        );
        let order = visible_order_from(model, &visible);
        *self.visible_order_cache.borrow_mut() = Some(VisibleOrderCache {
            model_order: model.order.as_ptr() as usize,
            model_order_len: model.order.len(),
            model_edges: model.edges.as_ptr() as usize,
            model_edges_len: model.edges.len(),
            expansion_rev: self.expansion.revision(),
            hide_connectors: self.hide_connectors,
            history_auto: self.history_auto.clone(),
            order,
        });
        let key = self.arrangement_key(model);
        // Visibility-only change: reuse the cached full arrangement and
        // filter it, so already-visible cards/lanes keep their exact rects.
        if matches!(&self.full_layout, Some((cached, _)) if *cached == key) {
            if let Some((_, full)) = self.full_layout.as_ref() {
                self.layout = Some(layout::filter_layout(full, &visible));
            }
            return;
        }
        // Arrangement change: compute the full arrangement over all
        // nodes/ghosts once, cache it, then filter to the visible set.
        let all_ids: BTreeSet<String> = model
            .nodes
            .keys()
            .chain(model.ghosts.keys())
            .cloned()
            .collect();
        let layout_by_type = |model: &Model, hide: bool, visible: &BTreeSet<String>| {
            crate::layout::layout_by_type_with_visible(model, hide, visible)
        };
        let layout_by_type_clusters =
            |model: &Model, hide: bool, visible: &BTreeSet<String>| {
                crate::layout::layout_by_type_clusters_with_visible(model, hide, visible)
            };
        let layout_visible = |model: &Model,
                              positions: &BTreeMap<String, (f32, f32)>,
                              hide: bool,
                              visible: &BTreeSet<String>| {
            layout::layout_visible_with(model, positions, hide, visible)
        };
        let full = if self.group_by_type {
            match self.group_layout {
                GroupLayout::Lanes => layout_by_type(model, self.hide_connectors, &all_ids),
                GroupLayout::Clusters => {
                    layout_by_type_clusters(model, self.hide_connectors, &all_ids)
                }
            }
        } else {
            layout_visible(model, &self.positions, self.hide_connectors, &all_ids)
        };
        let filtered = layout::filter_layout(&full, &visible);
        self.expandable = crate::expansion::expandable_decisions(model);
        self.full_layout = Some((key, full));
        self.layout = Some(filtered);
    }

    /// Whether `id` is an expandable decision in the currently laid-out model.
    pub(crate) fn is_expandable(&self, id: &str) -> bool {
        self.expandable.contains(id)
    }

    /// Reuse the frame's selection neighbourhood and search matches across
    /// every card/edge dimming query; recompute only when an input changed.
    pub(crate) fn dim_cache(&self, model: &Model) -> Rc<DimCache> {
        let overlay = self
            .diff
            .as_ref()
            .filter(|diff| diff.overlay)
            .and_then(|diff| diff.result.as_ref());
        let key = DimCacheKey {
            model: model as *const Model as usize,
            layout_rev: self.layout_rev,
            expansion_rev: self.expansion.revision(),
            hide_connectors: self.hide_connectors,
            selection: self.effective_selection(),
            search_query: self.search.query.clone(),
            filters: self.filters,
            diff_overlay: overlay.is_some(),
            diff_result_ptr: overlay.map_or(0, |result| Rc::as_ptr(result) as usize),
            diff_generation: self.diff.as_ref().map_or(0, |diff| diff.generation),
        };
        {
            let guard = self.dim_cache.borrow();
            if let Some((cached_key, value)) = guard.as_ref() {
                if *cached_key == key {
                    return value.clone();
                }
            }
        }
        let selected_ids = self.selected_ids();
        let neighbourhood = if selected_ids.is_empty() {
            None
        } else {
            let mut union = BTreeSet::new();
            for selected in &selected_ids {
                union.extend(panels::visible_neighbours(
                    model,
                    selected,
                    self.hide_connectors,
                ));
            }
            Some(union)
        };
        let search = if self.search.is_empty() {
            None
        } else {
            Some(panels::search_matches(model, &self.search.query))
        };
        let cache = Rc::new(DimCache {
            selected_ids,
            neighbourhood,
            search,
        });
        *self.dim_cache.borrow_mut() = Some((key, cache.clone()));
        cache
    }

    /// Which side the canvas is showing: the working tree, or a revision (its label).
    ///
    /// Compare answers from its landed result (a pending side change must not move the
    /// canvas). The history lens names its focused revision immediately, so the scope
    /// badge and the mutation guards agree with the cursor even before a compute lands.
    pub(crate) fn basis(&self) -> Basis {
        let result = self.diff.as_ref().and_then(|diff| diff.result.as_ref());
        if let Some(result) = result {
            if let diff_engine::DiffSide::Revision(_) = &result.to {
                return Basis::Revision(result.to.label());
            }
            return Basis::WorkingTree;
        }
        if self.diff.is_none() {
            if let Some(lens) = self.history_lens.as_ref() {
                if let diff_engine::DiffSide::Revision(revision) = &lens.request.to {
                    return Basis::Revision(revision.clone());
                }
            }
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
        self.shows_working_tree() && self.history.allows_mutation()
    }

    /// The comparison the canvas paints: Compare when it is open, otherwise the
    /// history lens. They are separate states, so moving one never retargets the
    /// other; this is only the presentation precedence.
    pub(crate) fn lens_diff(&self) -> Option<&DiffState> {
        self.diff.as_ref().or(self.history_lens.as_ref())
    }

    /// The working-tree model: `base_model` while an augmented projection is displayed,
    /// otherwise `model`.
    pub(crate) fn working_model(&self) -> Option<&Model> {
        self.base_model.as_ref().or(self.model.as_ref())
    }

    /// Rebuild `self.model` from `working_model()` plus the live diff result.
    ///
    /// While a comparison has been answered the displayed model starts from the side the `to`
    /// header names: the working tree, or the to revision's own snapshot. The `from` side's
    /// removed cards are overlaid on it, and the working tree itself is stashed in `base_model`.
    /// With no result (diff mode off, still computing, or refused) the working tree is the
    /// displayed model again and nothing is stashed.
    fn display_model(&mut self) {
        let working = match self.base_model.take() {
            Some(stashed) => stashed,
            None => match self.model.take() {
                Some(model) => model,
                None => return,
            },
        };
        // Compare owns the display while it is open; otherwise the history lens may
        // have an answered revision. The two never share a DiffState.
        let result = self
            .diff
            .as_ref()
            .and_then(|diff| diff.result.clone())
            .or_else(|| {
                if self.diff.is_none() {
                    self.history_lens
                        .as_ref()
                        .and_then(|lens| lens.result.clone())
                } else {
                    None
                }
            });
        match result {
            Some(result) => {
                // Compare projects removed cards onto its base. The history
                // lens over the live working tree only marks what is
                // uncommitted: the working model already holds every present
                // card, so overlaying the head's removed cards would show
                // stale pre-reload content. A historical lens still projects
                // the revision it names.
                let history_working = self.diff.is_none()
                    && self.history_lens.is_some()
                    && !matches!(self.basis(), Basis::Revision(_));
                if history_working {
                    self.model = Some(working);
                } else {
                    let base = if matches!(self.basis(), Basis::Revision(_)) {
                        crate::model::Model::from_snapshot(
                            &working.root,
                            &result.to_snapshot,
                            working.vcs,
                        )
                    } else {
                        working.clone()
                    };
                    self.model = Some(crate::model::with_removed(&base, &result.from_snapshot));
                    self.base_model = Some(working);
                }
            }
            None => self.model = Some(working),
        }
    }

    /// Drop selected ids the rebuilt displayed model no longer holds, with their extras.
    ///
    /// Every path that rebuilds `self.model` through `display_model()` owes this rule: an id
    /// that left the displayed model would otherwise leave the rail, the neighbourhood and the
    /// dimming reading a node that is not on the canvas. Retaining against the visible order
    /// promotes the earliest remaining selected id in store order, or clears everything when
    /// none remains; a selection that survived the rebuild is left untouched.
    fn drop_selection_that_left_the_displayed_model(&mut self, cx: &mut Context<Self>) {
        self.sync_selection_from_selected();
        let before = self.selected.clone();
        let order = self.visible_order();
        self.selection.retain(&order);
        self.selected = self.selection.primary.clone();
        if self.selected.is_none() {
            if before.is_some() {
                self.clear_extras();
            }
        } else if self.selected != before {
            self.refresh_extras(cx);
        }
    }

    /// Hide or show connectors, refitting so the condensed graph stays in view.
    pub(crate) fn toggle_hide_connectors(&mut self, cx: &mut Context<Self>) {
        self.hide_connectors = !self.hide_connectors;
        self.settings.hide_evaluation = self.hide_connectors;
        self.persist_settings();
        if self.hide_connectors {
            // Reconcile the selection against the visible order even when no selected id is a
            // connector: a hidden connector can still be the anchor while no longer selected.
            // retain drops hidden extras and clears any hidden anchor, while a selection that
            // survives the visible order is left untouched (no prose refresh or churn).
            self.sync_selection_from_selected();
            let before = self.selected.clone();
            let order = self.visible_order();
            self.selection.retain(&order);
            self.selected = self.selection.primary.clone();
            if self.selected.is_none() {
                if before.is_some() {
                    self.clear_extras();
                }
            } else if self.selected != before {
                self.refresh_extras(cx);
            }
            debug_assert!(
                !self.selected_ids().iter().any(|id| {
                    self.model
                        .as_ref()
                        .and_then(|model| model.nodes.get(id))
                        .is_some_and(|node| node.kind == deccy::record::Kind::Connector)
                }) && !self.selection.anchor().is_some_and(|id| {
                    self.model
                        .as_ref()
                        .and_then(|model| model.nodes.get(id))
                        .is_some_and(|node| node.kind == deccy::record::Kind::Connector)
                }),
                "hiding connectors must drop a selected hidden Connector and any Connector anchor"
            );
        }
        self.rebuild_layout();
        self.fit_pending = true;
        cx.notify();
    }

    /// Switch between grouped-by-type lanes and the free flow layout, persisting
    /// the choice. Manual card positions are kept untouched so flow mode
    /// restores them; any in-progress card drag is dropped.
    pub(crate) fn toggle_group_by_type(&mut self, cx: &mut Context<Self>) {
        self.group_by_type = !self.group_by_type;
        self.settings.group_by_type = self.group_by_type;
        self.persist_settings();
        self.card_drag = None;
        self.rebuild_layout();
        self.fit_pending = true;
        cx.notify();
    }

    /// Choose lanes or clusters for grouped mode, persist it best effort and refit.
    pub(crate) fn set_group_layout(&mut self, layout: GroupLayout, cx: &mut Context<Self>) {
        self.group_layout = layout;
        self.settings.group_layout = layout;
        self.persist_settings();
        self.card_drag = None;
        self.rebuild_layout();
        self.fit_pending = true;
        cx.notify();
    }

    /// Reconcile the selection against the currently visible order.
    pub(crate) fn reconcile_selection_to_visible(&mut self, cx: &mut Context<Self>) {
        self.sync_selection_from_selected();
        let before = self.selected.clone();
        let order = self.visible_order();
        self.selection.retain(&order);
        self.selected = self.selection.primary.clone();
        if self.selected.is_none() {
            if before.is_some() {
                self.clear_extras();
            }
        } else if self.selected != before {
            self.refresh_extras(cx);
        }
    }

    /// Toggle one decision's expansion, keeping its card anchored on screen.
    pub(crate) fn toggle_expansion(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.diff.is_some() {
            return;
        }
        let old_screen = self.layout.as_ref().and_then(|layout| {
            layout
                .cards
                .iter()
                .find(|card| card.id == id)
                .map(|card| self.viewport.screen(card.rect.centre()))
        });
        let Some(model) = self.model.as_ref() else {
            return;
        };
        if !self.expansion.toggle(model, id) {
            return;
        }
        // While a search is active the current expansion is recomputed from
        // the pre-search state on every query change, so mirror the manual
        // toggle there too or it would be discarded by the next refresh.
        if let Some(previous) = self.pre_search_expansion.as_mut() {
            if self.expansion.is_expanded(id) {
                previous.expand(model, id);
            } else {
                previous.collapse(id);
            }
        }
        self.rebuild_layout();
        self.sync_selection_from_selected();
        let before = self.selected.clone();
        let order = self.visible_order();
        self.selection.retain(&order);
        self.selected = self.selection.primary.clone();
        if self.selected.is_none() {
            if before.is_some() {
                self.clear_extras();
            }
        } else if self.selected != before {
            self.refresh_extras(cx);
        }
        if let Some(old) = old_screen {
            if let Some(new_centre) = self.layout.as_ref().and_then(|layout| {
                layout
                    .cards
                    .iter()
                    .find(|card| card.id == id)
                    .map(|card| card.rect.centre())
            }) {
                let new_screen = self.viewport.screen(new_centre);
                self.viewport.pan_by(old.0 - new_screen.0, old.1 - new_screen.1);
            }
        }
        cx.notify();
    }

    /// Expand every expandable decision (disabled while diff mode is on).
    pub(crate) fn expand_all(&mut self, cx: &mut Context<Self>) {
        if self.diff.is_some() {
            return;
        }
        let Some(model) = self.model.clone() else {
            return;
        };
        self.expansion.expand_all(&model);
        if let Some(previous) = self.pre_search_expansion.as_mut() {
            previous.expand_all(&model);
        }
        self.rebuild_layout();
        self.reconcile_selection_to_visible(cx);
        cx.notify();
    }

    /// Collapse back to the root decisions (disabled while diff mode is on).
    pub(crate) fn collapse_all(&mut self, cx: &mut Context<Self>) {
        if self.diff.is_some() {
            return;
        }
        self.expansion.collapse_all();
        if let Some(previous) = self.pre_search_expansion.as_mut() {
            previous.collapse_all();
        }
        self.rebuild_layout();
        self.reconcile_selection_to_visible(cx);
        cx.notify();
    }

    /// The expansion to restore when search ends: the pre-search state,
    /// except that whatever is selected must stay visible. Expanding along
    /// the reveal path to each selected node (and keeping a selected node's
    /// own expansion flag when it was hidden before the search) preserves
    /// the selection without keeping unrelated search-only reveals; a
    /// selection that was already visible before the search is untouched.
    fn restored_expansion_after_search(
        &self,
        previous: crate::expansion::ExpansionState,
    ) -> crate::expansion::ExpansionState {
        let Some(model) = self.model.clone() else {
            return previous;
        };
        let mut targets: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
        if let Some(selected) = &self.selected {
            targets.insert(selected.clone());
        }
        targets.extend(self.selected_ids());
        if targets.is_empty() {
            return previous;
        }
        let pre_visible = crate::expansion::visible_nodes(
            &model,
            &previous,
            self.hide_connectors,
        );
        let mut restored = previous;
        for target in &targets {
            if !pre_visible.contains(target) && self.expansion.is_expanded(target) {
                restored.expand(&model, target);
            }
        }
        crate::expansion::reveal_for_search(&model, &restored, &targets)
    }

    /// Temporarily reveal search matches by expanding from the pre-search state.
    pub(crate) fn refresh_search_expansion(&mut self, cx: &mut Context<Self>) {
        if self.search.query.is_empty() {
            if let Some(previous) = self.pre_search_expansion.take() {
                self.expansion = self.restored_expansion_after_search(previous);
                self.rebuild_layout();
                self.reconcile_selection_to_visible(cx);
            }
            return;
        }
        let Some(model) = self.model.clone() else {
            return;
        };
        if self.pre_search_expansion.is_none() {
            self.pre_search_expansion = Some(self.expansion.clone());
        }
        let base = self
            .pre_search_expansion
            .clone()
            .unwrap_or_default();
        let targets = panels::search_matches(&model, &self.search.query);
        self.expansion = crate::expansion::reveal_for_search(&model, &base, &targets);
        self.rebuild_layout();
        self.reconcile_selection_to_visible(cx);
    }

    /// Show the store's own name (the root's file-name basename only).
    pub(crate) fn store_label(&self) -> String {
        self.root
            .file_name()
            .map(|value| value.to_string_lossy().into_owned())
            .unwrap_or_else(|| self.root.display().to_string())
    }

    pub(crate) fn focus_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let handle = self.search_input.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
        self.search.active = true;
        cx.notify();
    }

    /// Leave search mode: drop focus from the component input and clear its query.
    pub(crate) fn close_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search.clear();
        if let Some(previous) = self.pre_search_expansion.take() {
            self.expansion = self.restored_expansion_after_search(previous);
        }
        let handle = self.search_input.read(cx).focus_handle(cx);
        if handle.is_focused(window) {
            window.blur(cx);
        }
        // `set_value` is silent, so the Change subscriber cannot reactivate the field.
        self.search_input
            .update(cx, |state, cx| state.set_value("", window, cx));
        self.rebuild_layout();
        self.reconcile_selection_to_visible(cx);
        cx.notify();
    }

    /// A press outside the field leaves the query in place but hands focus back.
    fn blur_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let handle = self.search_input.read(cx).focus_handle(cx);
        if handle.is_focused(window) {
            window.blur(cx);
        }
        self.search.active = false;
        cx.notify();
    }

    /// Mirror the component input's edits into the model used by the graph.
    fn on_search_input(
        &mut self,
        _input: Entity<InputState>,
        event: &InputEvent,
        cx: &mut Context<Self>,
    ) {
        match event {
            InputEvent::Change => {
                let query = self.search_input.read(cx).value().to_string();
                self.search.query = query;
                self.search.active = true;
                self.refresh_search_expansion(cx);
                cx.notify();
            }
            InputEvent::PressEnter { secondary, shift } => {
                // Enter cycles forward; Shift-Enter (and the secondary binding) back.
                self.cycle_search(!shift && !secondary, cx);
            }
            InputEvent::Focus => {
                self.search.active = true;
                cx.notify();
            }
            InputEvent::Blur => {
                self.search.active = false;
                cx.notify();
            }
        }
    }

    /// Mirror the branch-filter input into the history panel's branch filter.
    fn on_branch_filter_input(
        &mut self,
        _input: Entity<InputState>,
        event: &InputEvent,
        cx: &mut Context<Self>,
    ) {
        match event {
            InputEvent::Change => {
                let filter = self.branch_filter_input.read(cx).value().to_string();
                self.history.set_branch_filter(&filter);
                cx.notify();
            }
            InputEvent::Focus | InputEvent::Blur => cx.notify(),
            InputEvent::PressEnter { .. } => {}
        }
    }

    /// Open the component settings dialog, or close the active one. `settings_open`
    /// stays the single source of truth; the dialog's `on_close` writes it back.
    pub(crate) fn toggle_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.settings_open {
            self.settings_open = false;
            self.settings_command_input = None;
            self.settings_command_error = None;
            self.settings_command_sub = None;
            self.terminal_focused = false;
            if window.has_active_dialog(cx) {
                window.close_dialog(cx);
            }
            cx.notify();
            return;
        }
        self.settings_open = true;
        self.filters_open = false;
        self.actions_open = false;
        self.search.active = false;
        self.terminal_focused = false;
        let command_line = self
            .settings
            .agent
            .as_ref()
            .map(|config| settings::format_agent_command(&config.command))
            .unwrap_or_default();
        let command_error = self.settings.agent_error.clone();
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("agent command…")
                .default_value(command_line)
        });
        self.settings_command_input = Some(input.clone());
        self.settings_command_error = command_error;
        self.settings_command_sub = Some(cx.subscribe(&input, Self::on_settings_command_input));
        let view = cx.entity();
        window.open_dialog(cx, move |_, _, cx| {
            panels::render_settings(view.clone(), cx)
        });
        cx.notify();
    }

    /// Clear the transient settings command field state on any modal close path.
    pub(crate) fn clear_settings_command_state(&mut self) {
        self.settings_command_input = None;
        self.settings_command_error = None;
        self.settings_command_sub = None;
    }

    /// Focus the settings dialog's agent command input if it is open.
    pub(crate) fn focus_settings_command(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(input) = self.settings_command_input.clone() else {
            return;
        };
        let handle = input.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
        cx.notify();
    }

    /// Handle edits and Enter from the settings dialog's agent command input.
    fn on_settings_command_input(
        &mut self,
        _input: Entity<InputState>,
        event: &InputEvent,
        cx: &mut Context<Self>,
    ) {
        match event {
            InputEvent::Change => {
                self.settings_command_error = None;
                cx.notify();
            }
            InputEvent::PressEnter { .. } => {
                let _ = self.save_settings_command(cx);
                cx.notify();
            }
            _ => {}
        }
    }

    /// Parse the settings command field, validate and persist it, or show the error inline.
    pub(crate) fn save_settings_command(&mut self, cx: &mut Context<Self>) -> Result<(), String> {
        let Some(input) = self.settings_command_input.clone() else {
            let error = "agent command input is not open".to_string();
            self.settings_command_error = Some(error.clone());
            cx.notify();
            return Err(error);
        };
        let line = input.read(cx).value().to_string();
        let command = match settings::parse_agent_command(&line) {
            Ok(command) => command,
            Err(error) => {
                self.settings_command_error = Some(error.clone());
                cx.notify();
                return Err(error);
            }
        };
        if let Err(error) = self.settings.set_agent_command(command) {
            self.settings_command_error = Some(error.clone());
            cx.notify();
            return Err(error);
        }
        self.settings_command_error = None;
        self.persist_settings();
        cx.notify();
        Ok(())
    }

    pub(crate) fn settings_command_input(&self) -> Option<Entity<InputState>> {
        self.settings_command_input.clone()
    }

    pub(crate) fn settings_command_error(&self) -> Option<String> {
        self.settings_command_error.clone()
    }

    /// Open the agent composer dialog, closing competing overlays/modes first.
    pub(crate) fn open_agent_composer(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if window.has_active_dialog(cx) {
            window.close_dialog(cx);
        }
        let note = cx.new(|cx| {
            TextareaState::new(window, cx).placeholder("note for the agent…")
        });
        let sub = cx.subscribe(&note, |view, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                if let Some(composer) = view.agent_composer.as_mut() {
                    composer.error = None;
                }
                cx.notify();
            }
        });
        self.agent_composer = Some(AgentComposer {
            note,
            error: None,
            _sub: Some(sub),
        });
        self.actions_open = false;
        self.filters_open = false;
        self.search.active = false;
        self.settings_open = false;
        self.clear_settings_command_state();
        self.terminal_focused = false;
        let view = cx.entity();
        window.open_dialog(cx, move |_, _, cx| {
            panels::render_agent_composer(view.clone(), cx)
        });
        cx.notify();
    }

    /// Clear the composer state and dismiss its dialog when one is mounted.
    pub(crate) fn close_agent_composer(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.agent_composer = None;
        if window.has_active_dialog(cx) {
            window.close_dialog(cx);
        }
        self.terminal_focused = false;
        cx.notify();
    }

    pub(crate) fn agent_composer_note(&self) -> Option<Entity<TextareaState>> {
        self.agent_composer.as_ref().map(|composer| composer.note.clone())
    }

    pub(crate) fn agent_composer_error(&self) -> Option<String> {
        self.agent_composer
            .as_ref()
            .and_then(|composer| composer.error.clone())
    }

    pub(crate) fn agent_composer_rows(&self) -> Vec<AgentNodeRow> {
        let Some(model) = self.working_model() else {
            return Vec::new();
        };
        agent_ui::composer_rows(model, &self.selected_ids())
    }

    fn set_agent_composer_error(&mut self, error: Option<String>) {
        if let Some(composer) = self.agent_composer.as_mut() {
            composer.error = error;
        }
    }

    pub(crate) fn clear_agent_composer_error(&mut self) {
        self.set_agent_composer_error(None);
    }

    pub(crate) fn agent_is_running(&self) -> bool {
        self.agent_status.is_some_and(|status| status.is_running())
    }

    pub(crate) fn agent_status(&self) -> Option<AgentStatus> {
        self.agent_status
    }

    pub(crate) fn agent_log_text(&self) -> String {
        self.agent_log.text()
    }

    pub(crate) fn agent_log_truncated(&self) -> bool {
        self.agent_log.is_truncated()
    }

    pub(crate) fn agent_command_template(&self) -> Option<String> {
        if let Some(template) = &self.agent_command {
            return Some(template.clone());
        }
        self.settings
            .agent
            .as_ref()
            .map(|config| agent_ui::command_preview(&config.command))
    }

    /// The composer preview always follows the currently configured agent command,
    /// not the last-run template retained for the Agent drawer header.
    pub(crate) fn agent_composer_command_template(&self) -> Option<String> {
        self.settings
            .agent
            .as_ref()
            .map(|config| agent_ui::command_preview(&config.command))
    }

    /// Validate the composer, build the prompt, and spawn the configured CLI agent.
    pub(crate) fn submit_agent(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let Some(note) = self.agent_composer_note() else {
            return Err("agent composer is not open".to_string());
        };
        let note_text = note.read(cx).value().to_string();
        if !self.can_mutate() {
            let error =
                "the history lens is showing a revision — return to the working tree first"
                    .to_string();
            self.set_agent_composer_error(Some(error.clone()));
            cx.notify();
            return Err(error);
        }
        let selected_ids = self.selected_ids();
        let blocker = agent_ui::run_blocker(
            selected_ids.len(),
            &note_text,
            self.settings.agent.as_ref(),
            self.settings.agent_error.as_deref(),
            self.agent_is_running(),
            self.action_task.is_some(),
        );
        if let Some(error) = blocker {
            self.set_agent_composer_error(Some(error.clone()));
            cx.notify();
            return Err(error);
        }
        let Some(model) = self.working_model().cloned() else {
            let error = "no store loaded".to_string();
            self.set_agent_composer_error(Some(error.clone()));
            cx.notify();
            return Err(error);
        };
        let prompt = match crate::agent::build_prompt(&model, &selected_ids, &note_text) {
            Ok(prompt) => prompt,
            Err(error) => {
                self.set_agent_composer_error(Some(error.clone()));
                cx.notify();
                return Err(error);
            }
        };
        let Some(config) = self.settings.agent.clone() else {
            let error = agent_ui::run_blocker(
                1,
                "note",
                None,
                self.settings.agent_error.as_deref(),
                false,
                false,
            )
            .unwrap_or_else(|| "agent is not configured".to_string());
            self.set_agent_composer_error(Some(error.clone()));
            cx.notify();
            return Err(error);
        };
        let template = agent_ui::command_preview(&config.command);
        let invocation = match config.invocation(&prompt) {
            Ok(invocation) => invocation,
            Err(error) => {
                self.set_agent_composer_error(Some(error.clone()));
                cx.notify();
                return Err(error);
            }
        };
        let session =
            match AgentSession::spawn(&self.root, &invocation.argv, invocation.stdin.clone()) {
                Ok(session) => session,
                Err(error) => {
                    self.set_agent_composer_error(Some(error.clone()));
                    cx.notify();
                    return Err(error);
                }
            };

        self.agent_session = Some(session);
        self.agent_status = Some(AgentStatus::Running);
        self.agent_log = AgentLog::new();
        self.agent_command = Some(template);
        if self.notice.as_deref() == Some(AGENT_QUIT_NOTICE) {
            self.notice = None;
        }
        self.agent_quit_armed = false;
        self.close_agent_composer(window, cx);
        self.drawer_open = true;
        self.drawer_tab = DrawerTab::Agent;
        self.actions_open = false;
        self.terminal_focused = false;
        self.agent_task = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(30))
                    .await;
                let running = this
                    .update(cx, |view, cx| {
                        view.pump_agent(cx);
                        view.agent_is_running()
                    })
                    .unwrap_or(false);
                if !running {
                    break;
                }
            }
        }));
        cx.notify();
        Ok(())
    }

    /// Drain available agent events without blocking, finalizing on exit or disconnect.
    pub(crate) fn pump_agent(&mut self, cx: &mut Context<Self>) {
        let mut changed = false;
        let mut exited: Option<(Option<i32>, bool)> = None;
        loop {
            let result = match self.agent_session.as_ref() {
                Some(session) => session.try_recv(),
                None => break,
            };
            match result {
                Ok(AgentEvent::Output { stream, text }) => {
                    self.agent_log.push(stream, &text);
                    changed = true;
                }
                Ok(AgentEvent::Exited { code, cancelled }) => {
                    exited = Some((code, cancelled));
                    break;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => break,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    exited = Some((None, false));
                    break;
                }
            }
        }
        if let Some((code, cancelled)) = exited {
            self.agent_log.finish();
            self.agent_status = Some(AgentStatus::Exited { code, cancelled });
            self.agent_quit_armed = false;
            if self.notice.as_deref() == Some(AGENT_QUIT_NOTICE) {
                self.notice = None;
            }
            self.agent_session = None;
            self.reload(cx);
            changed = true;
        }
        if changed {
            cx.notify();
        }
    }

    /// Ask the running agent process to terminate; the exit event finalizes status.
    pub(crate) fn cancel_agent(&mut self, cx: &mut Context<Self>) {
        if !self.agent_is_running() {
            return;
        }
        if let Some(session) = self.agent_session.as_ref() {
            session.cancel();
            cx.notify();
        }
    }

    /// Coalesced background reload. The old model stays on screen until the new one is ready.
    pub(crate) fn reload(&mut self, cx: &mut Context<Self>) {
        if !self.reload_state.request() {
            return;
        }
        let root = self.root.clone();
        self.load_task = Some(cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { Model::load(&root) })
                .await;
            this.update(cx, |view, cx| {
                view.load_task = None;
                view.apply_load(result, cx);
                cx.notify();
            })
            .ok();
        }));
    }

    fn apply_load(&mut self, result: Result<Model, LoadError>, cx: &mut Context<Self>) {
        match result {
            Ok(model) => {
                let settings_path = settings::path(&model.root);
                // The freshly loaded store is the working tree; a live overlay is re-projected
                // from it below, so nothing is stashed yet.
                self.base_model = None;
                self.reconcile_conflicts_after_load(&model);
                self.model = Some(model);
                self.error = None;
                self.notice = None;
                self.clear_agent_composer_error();
                // A watcher that failed while the store was absent gets another chance now.
                if self.watcher.is_none() {
                    self.watch_failed = false;
                }

                self.apply_settings_to(&settings_path);
                // A fresh load is always the working tree; whatever basis the canvas shows now
                // is rebuilt from it by `display_model`, so the reload cannot move the canvas.
                let basis = self.basis();
                self.display_model();
                debug_assert_eq!(
                    basis,
                    self.basis(),
                    "reloading the working tree must not change the displayed basis"
                );
                if let Some(model) = self.model.as_ref() {
                    self.expansion.prune(model);
                    if let Some(previous) = self.pre_search_expansion.as_mut() {
                        previous.prune(model);
                    }
                }
                // Manual centres survive for ids the working tree still knows, its ghosts, the
                // ids the displayed model carries, and the ids the live comparison reports as
                // removed — those cards are on screen again through the overlay projection.
                let removed = self
                    .diff
                    .as_ref()
                    .and_then(|diff| diff.result.as_ref())
                    .map(|result| {
                        result
                            .graph
                            .removed
                            .iter()
                            .map(|entry| entry.id.clone())
                            .collect::<Vec<String>>()
                    })
                    .unwrap_or_default();
                let working = self.base_model.as_ref().or(self.model.as_ref());
                let displayed = self.model.as_ref();
                self.positions.retain(|id, _| {
                    working.is_some_and(|model| {
                        model.nodes.contains_key(id) || model.ghosts.contains_key(id)
                    }) || displayed.is_some_and(|model| {
                        model.nodes.contains_key(id) || model.ghosts.contains_key(id)
                    }) || removed.contains(id)
                });
                self.sync_selection_from_selected();
                let order = self.visible_order();
                self.selection.retain(&order);
                self.selected = self.selection.primary.clone();
                if self.selected.is_none() {
                    self.clear_extras();
                }
                // Keep the manual centres (the layout_with(...) case) through the toggle-aware
                // projection rather than bypassing it.
                self.rebuild_layout();
                self.fit_pending = false;
                if self.selected.is_some() {
                    self.refresh_extras(cx);
                }
                // A live comparison must follow the store it was answered from.
                if self.diff.is_some() {
                    self.refresh_diff(cx);
                }
                // Working-tree content is generation-scoped: a reload invalidates
                // its lens answer while immutable revision layers and lenses stay.
                let working_lens = self.history_lens.as_ref().is_some_and(|lens| {
                    matches!(lens.request.to, diff_engine::DiffSide::WorkingTree)
                });
                let working_focus = self.history.scope().is_working_tree();
                self.history.bump_working();
                if working_lens || working_focus {
                    self.history_lens = None;
                    self.history_lens_task = None;
                    self.history_request = None;
                    self.history_auto.clear();
                }
                if working_focus {
                    // Refresh the working-tree focus against the new model. The
                    // cleared lens makes this a fresh compute, not a same-request
                    // no-op that would keep the pre-reload answer.
                    self.apply_history_focus(cx);
                } else if working_lens {
                    self.display_model();
                    self.rebuild_layout();
                    cx.notify();
                }
            }
            Err(failure) => {
                let text = failure.to_string();
                self.error = Some(text.clone());
                self.notice = Some(text.clone());
                self.runs.push(Run {
                    label: "reload".into(),
                    argv: vec![],
                    exit: None,
                    stdout: String::new(),
                    stderr: text,
                });
                self.drawer_open = true;
            }
        }
        if self.reload_state.finished() {
            self.reload(cx);
        }
    }

    /// Enter or leave diff mode: a working-tree self comparison opens on the Diff tab.
    pub(crate) fn toggle_diff(&mut self, cx: &mut Context<Self>) {
        // Entering (or leaving) diff mode cancels any in-progress marquee drag; a stale
        // release must not finish a selection into the read-only comparison.
        self.marquee = None;
        if self.diff.is_some() {
            self.close_diff(cx);
            return;
        }
        // Diff and conflict modes are mutually exclusive: entering diff
        // closes conflict mode (and its workspace) first.
        if self.conflict_view.open {
            self.conflict_view = crate::conflict_view::ConflictView::default();
        }
        self.diff = Some(DiffState::new(diff_engine::DiffRequest {
            from: diff_engine::DiffSide::WorkingTree,
            to: diff_engine::DiffSide::WorkingTree,
        }));
        // Multi-selection is a working-tree-only affordance; entering diff mode keeps only
        // the primary/focused node.
        self.sync_selection_from_selected();
        self.selection.drop_extras();
        self.selected = self.selection.primary.clone();
        // The user asked for this comparison, so the graph refits when its answer lands, and
        // the augmented projection is what the pane must frame from the first frame on.
        self.diff_refit = true;
        self.fit_pending = true;
        self.fit_hold = true;
        self.rebuild_layout();
        self.refresh_diff(cx);
        self.start_revisions_listing(cx);
        cx.notify();
    }

    /// Leave diff mode, dropping the state and the in-flight compute.
    pub(crate) fn close_diff(&mut self, cx: &mut Context<Self>) {
        self.diff_text_viewer = None;
        self.history_hover = None;
        self.history_pin = None;
        self.history_row_press = false;
        self.diff = None;
        self.diff_task = None;
        self.diff_text_task = None;
        self.diff_text_key = None;
        self.diff_text_queue.clear();
        self.diff_revisions_task = None;
        self.diff_refusal = None;
        self.diff_refit = false;
        // The dropped task can no longer report back, so the coalescing slot is released here.
        self.diff_reload = watch::ReloadState::default();
        // The overlay's cards leave with the comparison: the working tree is displayed again,
        // and a selection that named one of those cards leaves with them.
        self.display_model();
        self.drop_selection_that_left_the_displayed_model(cx);
        self.rebuild_layout();
        self.fit_pending = true;
        self.fit_hold = true;
        cx.notify();
    }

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
        self.diff.is_some()
    }

    /// Open Compare without toggling an already open comparison closed.
    pub(crate) fn open_compare(&mut self, cx: &mut Context<Self>) {
        if self.diff.is_none() {
            self.toggle_diff(cx);
        }
    }

    /// Close Compare, leaving the history panel mounted and focused.
    pub(crate) fn close_compare(&mut self, cx: &mut Context<Self>) {
        if self.diff.is_some() {
            self.close_diff(cx);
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
    pub(crate) fn open_history_versions(&mut self, node: &str, cx: &mut Context<Self>) {
        let Some(info) = self.history_stack(node) else {
            return;
        };
        let branch_of = |revision: &crate::history::RevisionId| match revision {
            crate::history::RevisionId::Commit(id) => match self.history.listing() {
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
            crate::history::RevisionId::WorkingTree => "working tree".to_string(),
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
        cx.notify();
    }

    /// The Versions rail, when one is open.
    pub(crate) fn history_versions(&self) -> Option<&HistoryVersions> {
        self.history_versions.as_ref()
    }

    /// Select one row in the Versions rail (toggling it).
    pub(crate) fn select_history_version(&mut self, index: usize, cx: &mut Context<Self>) {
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
        cx.notify();
    }

    /// Open an explicit Compare of two Versions rows. The history cursor is not
    /// touched: Compare is its own comparison state.
    pub(crate) fn compare_history_versions(
        &mut self,
        from: usize,
        to: usize,
        cx: &mut Context<Self>,
    ) {
        let Some(rail) = self.history_versions.as_ref() else {
            return;
        };
        let (Some(from), Some(to)) = (rail.entries.get(from), rail.entries.get(to)) else {
            return;
        };
        let request = diff_engine::DiffRequest {
            from: history_diff_side(&from.revision),
            to: history_diff_side(&to.revision),
        };
        self.open_compare(cx);
        if let Some(diff) = self.diff.as_mut() {
            diff.request = request;
            diff.result = None;
            diff.error = None;
            diff.running = true;
            diff.overlay = true;
            diff.resolve_default = false;
            diff.text.clear();
        }
        self.refresh_diff(cx);
        cx.notify();
    }

    /// Whether the Versions rail can compare `index` with the history focus:
    /// a rail must be open, the entry must exist and it must not be the focus
    /// version itself.
    pub fn can_compare_history_version_with_focus(&self, index: usize) -> bool {
        let Some(rail) = self.history_versions.as_ref() else {
            return false;
        };
        let Some(entry) = rail.entries.get(index) else {
            return false;
        };
        entry.revision != self.history.focus()
    }

    /// Open an explicit Compare of one Versions row with the history focus. The
    /// history cursor is not moved: Compare is its own comparison state.
    pub fn compare_history_version_with_focus(
        &mut self,
        index: usize,
        cx: &mut Context<Self>,
    ) {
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
        let request = diff_engine::DiffRequest {
            from: history_diff_side(&entry.revision),
            to: history_diff_side(&focus),
        };
        self.open_compare(cx);
        if let Some(diff) = self.diff.as_mut() {
            diff.request = request;
            diff.result = None;
            diff.error = None;
            diff.running = true;
            diff.overlay = true;
            diff.resolve_default = false;
            diff.text.clear();
        }
        self.refresh_diff(cx);
        cx.notify();
    }

    /// Affected paths in the current history range, metadata only.
    pub(crate) fn history_paths(&self) -> Vec<HistoryPath> {
        self.history.range_paths(&self.history.dag())
    }

    /// Select and reveal the node behind one affected path, then open the lazy
    /// text-diff viewer for it. The history cursor is untouched.
    pub(crate) fn select_history_path(&mut self, path: &str, cx: &mut Context<Self>) {
        let Some(entry) = self
            .history_paths()
            .into_iter()
            .find(|entry| entry.path == path)
        else {
            return;
        };
        self.selected = Some(entry.node.clone());
        self.sync_selection_from_selected();
        if let Some(model) = self.model.clone() {
            let base = self.expansion.clone();
            let targets: BTreeSet<String> = [entry.node.clone()].into_iter().collect();
            self.expansion = crate::expansion::reveal_for_search(&model, &base, &targets);
        }
        let key = format!("claim:{}:{}", entry.node, entry.path);
        if self.diff.is_some() {
            self.open_text_diff(key, cx);
        } else if self.history_lens.is_some() {
            // The history lens owns its own text map; the click starts the same lazy,
            // capped load the Compare viewer uses instead of leaving `Loading` forever.
            self.open_history_text_diff(key, cx);
        }
        self.rebuild_layout();
        cx.notify();
    }

    /// Collapse or expand the persistent history panel.
    pub(crate) fn toggle_history_panel(&mut self, cx: &mut Context<Self>) {
        self.history.toggle_collapsed();
        cx.notify();
    }

    /// Select a branch (and its head) in the history panel.
    pub(crate) fn select_history_branch(
        &mut self,
        branch: &str,
        head: &str,
        cx: &mut Context<Self>,
    ) {
        if self.history.select_branch(branch, head) {
            self.apply_history_focus(cx);
        }
    }

    /// Move the history focus to one revision and apply its lens.
    pub(crate) fn focus_history_revision(
        &mut self,
        branch: &str,
        revision: &str,
        cx: &mut Context<Self>,
    ) {
        if self.history.focus_revision(branch, revision) {
            self.apply_history_focus(cx);
        }
    }

    /// Return the history focus to the working tree and drop the temporary reveal.
    pub(crate) fn focus_history_working_tree(&mut self, cx: &mut Context<Self>) {
        if let Some(branch) = self
            .history
            .selection()
            .primary()
            .map(str::to_string)
        {
            self.history.focus_working_tree(&branch);
        }
        self.apply_history_focus(cx);
    }

    /// Start (or reuse) the one generation prefetching every missing edge of an
    /// anchored range, nearest the focus first. A focus change supersedes the old
    /// generation, so a late edge from it can never overwrite the new range.
    fn start_history_range_prefetch(
        &mut self,
        dag: &crate::history::HistoryDag,
        cx: &mut Context<Self>,
    ) {
        let missing: Vec<crate::history::EdgeKey> = self
            .history
            .range_edges(dag)
            .into_iter()
            .filter(|edge| {
                !edge.parent().is_working_tree()
                    && !edge.child().is_working_tree()
                    && self.history.cached_layer(edge).is_none()
            })
            .collect();
        if missing.is_empty() {
            self.history_range_task = None;
            return;
        }
        let Some(request_id) = self.history.request_for_range(dag) else {
            return;
        };
        if self
            .history_range_task
            .as_ref()
            .is_some_and(|(pending, _)| *pending == request_id)
        {
            return;
        }
        let root = self.root.clone();
        let path_var = std::env::var_os("PATH").unwrap_or_default();
        let task = cx.spawn(async move |this, cx| {
            for edge in missing {
                let request = diff_engine::DiffRequest {
                    from: history_diff_side(edge.parent()),
                    to: history_diff_side(edge.child()),
                };
                let root = root.clone();
                let path_var = path_var.clone();
                let outcome = cx
                    .background_executor()
                    .spawn(async move { diff_engine::compute(&root, &path_var, &request) })
                    .await;
                let keep = this
                    .update(cx, |view, cx| {
                        if !view
                            .history_range_task
                            .as_ref()
                            .is_some_and(|(pending, _)| *pending == request_id)
                        {
                            return false;
                        }
                        match outcome {
                            Ok(result) => {
                                let layer = layer_from_result(&edge, &result);
                                let status = view.history.apply_answer(request_id, layer);
                                if matches!(
                                    status,
                                    CacheStatus::Inserted
                                        | CacheStatus::Upgraded
                                        | CacheStatus::Replaced
                                        | CacheStatus::Unchanged
                                ) {
                                    view.history.store_lens_result(
                                        edge.clone(),
                                        std::rc::Rc::new(result),
                                    );
                                }
                                // Each edge paints as it lands: stacks, paths and marks grow
                                // while the range indicator stays provisional until the last one.
                                view.display_model();
                                view.rebuild_layout();
                                view.follow_history_focus();
                                cx.notify();
                            }
                            Err(error) => {
                                // One failed edge is local: it records its own error and
                                // leaves every other layer and mark browsable. The range
                                // stays provisional while the error is present.
                                view.history.record_layer_failure(
                                    request_id,
                                    edge.clone(),
                                    &error.to_string(),
                                );
                                cx.notify();
                            }
                        }
                        true
                    })
                    .ok();
                if keep != Some(true) {
                    break;
                }
            }
            this.update(cx, |view, cx| {
                if view
                    .history_range_task
                    .as_ref()
                    .is_some_and(|(pending, _)| *pending == request_id)
                {
                    view.history_range_task = None;
                    cx.notify();
                }
            })
            .ok();
        });
        self.history_range_task = Some((request_id, task));
    }

    /// Recompute the lens and the temporary reveal from the current history focus.
    ///
    /// Revision edges consult [`HistoryView`]'s cache first: a cached focus is
    /// painted without starting a new compute (and its request token rejects a
    /// stale answer). The working-tree pseudo-change is generation-scoped, so it
    /// is always computed against the current head; the working tree stays
    /// mutable either way.
    pub(crate) fn apply_history_focus(&mut self, cx: &mut Context<Self>) {
        let dag = self.history.dag();
        let base = self.expansion.expanded().clone();
        let reveal = self
            .history
            .reveal(&dag, &base, HistoryRevealConfig::new(64));
        self.history_auto = reveal.revealed;

        // An anchored range prefetches every missing edge under one generation.
        // The unanchored focus keeps its single parent -> focus edge.
        let anchored = self
            .history
            .selection()
            .primary()
            .and_then(|branch| self.history.selection().cursor(branch))
            .and_then(|cursor| cursor.anchor())
            .is_some();
        if anchored {
            self.start_history_range_prefetch(&dag, cx);
        } else {
            self.history_range_task = None;
        }

        let request = self
            .history
            .lens_request(&dag)
            .map(|(from, to)| diff_engine::DiffRequest {
                from: history_diff_side(&from),
                to: history_diff_side(&to),
            });
        let Some(request) = request else {
            self.history_lens = None;
            self.history_lens_task = None;
            self.history_request = None;
            self.history_range_task = None;
            self.display_model();
            self.rebuild_layout();
            cx.notify();
            return;
        };

        let working_tree = matches!(request.to, diff_engine::DiffSide::WorkingTree);
        let lens_edge = self.history.lens_edges(&dag).first().cloned();
        // A cache hit restores the whole answered lens (marks and model), not just
        // its basis: the compact layer alone is projected into a result when that
        // is all the cache kept. Working-tree answers are scoped to their head
        // edge as well as their generation.
        let cached_result = lens_edge.as_ref().and_then(|edge| {
            if working_tree {
                self.history
                    .working_cached_result(self.history.working_key(), edge)
            } else {
                self.history.cached_lens_result(edge)
            }
        });

        let same = self
            .history_lens
            .as_ref()
            .is_some_and(|lens| lens.request == request);
        if same {
            if let (Some(result), Some(lens)) = (
                cached_result,
                self.history_lens
                    .as_mut()
                    .filter(|lens| lens.result.is_none()),
            ) {
                lens.result = Some(result);
                lens.running = false;
                self.history_lens_task = None;
            }
            self.display_model();
            self.rebuild_layout();
            self.follow_history_focus();
            cx.notify();
            return;
        }

        let mut lens = DiffState::new(request);
        lens.resolve_default = false;
        self.history_request = None;
        if let Some(result) = cached_result {
            lens.result = Some(result);
            lens.running = false;
            self.history_lens = Some(lens);
            self.history_lens_task = None;
        } else {
            // The working tree is generation-scoped rather than a revision-cache
            // entry; every other edge asks the cache, which returns no request on
            // a hit (so a cached edge without a projection would still not compute).
            // An anchored range already owns the cache generation through its
            // prefetch, so its lens stays a display-only comparison and never
            // supersedes that generation.
            let request_id = if working_tree || anchored {
                None
            } else {
                self.history.request_for_focus(&dag)
            };
            if request_id.is_some() || working_tree || anchored {
                self.history_request = request_id;
                self.history_lens = Some(lens);
                self.refresh_history_lens(cx);
            } else {
                lens.running = false;
                self.history_lens = Some(lens);
                self.history_lens_task = None;
            }
        }
        self.display_model();
        self.rebuild_layout();
        // A cached row click paints without an answer callback, so follow here as
        // well; a fresh compute follows again when its answer lands.
        self.follow_history_focus();
        cx.notify();
    }

    /// Step the history focus to the previous listed revision.
    pub(crate) fn history_previous_change(&mut self, cx: &mut Context<Self>) {
        let order = self.history_revision_order();
        if self.history.previous_change(&order).is_some() {
            self.apply_history_focus(cx);
            self.follow_history_focus();
        }
    }

    /// Step the history focus to the next listed revision.
    pub(crate) fn history_next_change(&mut self, cx: &mut Context<Self>) {
        let order = self.history_revision_order();
        if self.history.next_change(&order).is_some() {
            self.apply_history_focus(cx);
            self.follow_history_focus();
        }
    }

    /// Pin an anchor at the focus' first parent, or clear the pinned anchor.
    pub(crate) fn toggle_history_anchor(&mut self, cx: &mut Context<Self>) {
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
                crate::history::RevisionId::Commit(revision) => self
                    .history
                    .dag()
                    .parents(&revision)
                    .and_then(|parents| parents.first().cloned())
                    .map(|id| crate::history::RevisionId::commit(&id)),
                crate::history::RevisionId::WorkingTree => self
                    .history
                    .selection()
                    .cursor(&branch)
                    .map(|cursor| cursor.head())
                    .filter(|head| !head.is_empty())
                    .map(|head| crate::history::RevisionId::commit(head)),
            };
            if let Some(anchor) = anchor {
                self.history.set_anchor(&branch, anchor);
            }
        }
        self.apply_history_focus(cx);
    }

    /// Toggle whether the panel follows the primary cursor. Turning it on
    /// immediately brings the current focus into view; turning it off leaves the
    /// viewport exactly where it is.
    pub(crate) fn toggle_history_follow(&mut self, cx: &mut Context<Self>) {
        self.history.toggle_follow();
        if self.history.follows() {
            self.follow_history_focus();
        }
        cx.notify();
    }

    /// Toggle layer markers. Presentation only: the focus, marks, versions and
    /// caches are untouched and nothing is recomputed.
    pub(crate) fn toggle_history_layers(&mut self, cx: &mut Context<Self>) {
        self.history.toggle_layers();
        cx.notify();
    }

    /// Toggle origin/provenance labels. Presentation only.
    pub(crate) fn toggle_history_origins(&mut self, cx: &mut Context<Self>) {
        self.history.toggle_origins();
        cx.notify();
    }

    /// Open or close the history branch picker, focusing its filter input when
    /// it opens.
    pub(crate) fn toggle_history_branch_picker(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.history.toggle_branch_picker();
        if self.history.branch_picker_open() {
            let handle = self.branch_filter_input.read(cx).focus_handle(cx);
            window.focus(&handle, cx);
        } else {
            let handle = self.branch_filter_input.read(cx).focus_handle(cx);
            if handle.is_focused(window) {
                window.blur(cx);
            }
        }
        cx.notify();
    }

    /// Clear the branch filter and its input, restoring every branch.
    pub(crate) fn clear_history_branch_filter(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.history.set_branch_filter("");
        self.branch_filter_input
            .update(cx, |state, cx| state.set_value("", window, cx));
        cx.notify();
    }

    /// The node the history lens most wants on screen: the first marked node of
    /// the answered comparison that the displayed model holds, or the selection
    /// while no answer names one.
    pub(crate) fn history_follow_target(&self) -> Option<String> {
        let marked = self
            .lens_diff()
            .and_then(|lens| lens.result.as_ref())
            .and_then(|result| {
                result
                    .marks
                    .keys()
                    .find(|id| {
                        self.model
                            .as_ref()
                            .is_some_and(|model| model.nodes.contains_key(*id))
                    })
                    .cloned()
            });
        marked.or_else(|| self.selected.clone())
    }

    /// Keep the focused/change node centred while follow is on. It reuses the
    /// existing viewport centring (same zoom, no refit) and does nothing when
    /// follow is off, the pane has not been measured, or no target is visible.
    pub(crate) fn follow_history_focus(&mut self) -> bool {
        if !self.history.follows() {
            return false;
        }
        let Some(bounds) = self.graph_pane_bounds else {
            return false;
        };
        let Some(target) = self.history_follow_target() else {
            return false;
        };
        let Some(rect) = self.layout.as_ref().and_then(|layout| {
            layout
                .cards
                .iter()
                .find(|card| card.id == target)
                .map(|card| card.rect)
        }) else {
            return false;
        };
        let pane = (f32::from(bounds.size.width), f32::from(bounds.size.height));
        self.viewport = self.viewport.centred_on(&rect, pane);
        true
    }

    /// The listed revisions oldest first, the order previous/next step through.
    fn history_revision_order(&self) -> Vec<String> {
        match self.history.listing() {
            HistoryListing::Ready(rows) => {
                rows.iter().rev().map(|row| row.revision.clone()).collect()
            }
            _ => Vec::new(),
        }
    }

    /// Start the background listing once, when the panel first renders.
    pub(crate) fn ensure_history_listing(&mut self, cx: &mut Context<Self>) {
        if self.history_task.is_none() && matches!(self.history.listing(), HistoryListing::Idle) {
            self.start_history_listing(cx);
        }
    }

    /// List the repository's revisions for the persistent history panel. A
    /// failure stays in the panel and keeps the last good timeline. After a
    /// successful listing with a repository, the current real ref is selected as
    /// the primary cursor and the head -> working-tree lens is requested, so
    /// uncommitted changes are shown by default without entering Compare.
    pub(crate) fn start_history_listing(&mut self, cx: &mut Context<Self>) {
        let root = self.root.clone();
        let path = std::env::var_os("PATH").unwrap_or_default();
        self.history.set_listing(HistoryListing::Loading);
        self.history_task = Some(cx.spawn(async move |this, cx| {
            let (listed, refs) = cx
                .background_executor()
                .spawn(async move {
                    let backend = deccy::vcs::detect(&root, &path);
                    let listed = revisions::list(backend, &root, &path, 0);
                    let refs = revisions::list_refs(backend, &root, &path).unwrap_or_default();
                    (listed, refs)
                })
                .await;
            this.update(cx, |view, cx| {
                view.history_task = None;
                match listed {
                    Ok(entries) => {
                        let rows = history_rows(&entries, &refs);
                        view.history
                            .set_listing(HistoryListing::Ready(rows.clone()));
                        // A repository's current ref becomes the primary cursor. With
                        // no repository (or no refs) the working-tree focus stays as
                        // it is and no revision side is ever requested.
                        let primary = refs
                            .iter()
                            .find(|named| named.current)
                            .map(|named| named.name.clone())
                            .or_else(|| refs.first().map(|named| named.name.clone()))
                            .or_else(|| rows.first().map(|row| row.branch.clone()))
                            .filter(|name| !name.is_empty());
                        if let Some(branch) = primary {
                            let head = refs
                                .iter()
                                .find(|named| named.name == branch)
                                .map(|named| named.revision.clone())
                                .or_else(|| {
                                    rows.iter()
                                        .find(|row| row.branch == branch)
                                        .map(|row| row.revision.clone())
                                })
                                .unwrap_or_default();
                            if !head.is_empty() {
                                view.select_history_branch(&branch, &head, cx);
                            }
                        }
                    }
                    Err(error) => view.history.set_listing(HistoryListing::Failed(error)),
                }
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    /// Recompute the history lens' comparison in the background.
    pub(crate) fn refresh_history_lens(&mut self, cx: &mut Context<Self>) {
        let root = self.root.clone();
        let path_var = std::env::var_os("PATH").unwrap_or_default();
        // The serial spans every lens, not just this one: an answer from an
        // older focus can never match a newer lens' generation.
        self.history_lens_serial = self.history_lens_serial.wrapping_add(1);
        let generation = self.history_lens_serial;
        let Some(lens) = self.history_lens.as_mut() else {
            return;
        };
        lens.generation = generation;
        lens.running = true;
        lens.error = None;
        let request = lens.request.clone();
        self.history_lens_task = Some(cx.spawn(async move |this, cx| {
            let outcome = cx
                .background_executor()
                .spawn(async move { diff_engine::compute(&root, &path_var, &request) })
                .await;
            this.update(cx, |view, cx| {
                view.history_lens_task = None;
                view.apply_history_lens(generation, outcome, cx);
                cx.notify();
            })
            .ok();
        }));
    }

    /// Apply a history lens answer; a superseded generation writes nothing.
    pub(crate) fn apply_history_lens(
        &mut self,
        generation: u64,
        outcome: Result<diff_engine::DiffResult, diff_engine::DiffError>,
        cx: &mut Context<Self>,
    ) {
        let applied = match self.history_lens.as_mut() {
            Some(lens) => lens.accept(generation, outcome),
            None => false,
        };
        if applied {
            let sides = self
                .history_lens
                .as_ref()
                .map(|lens| (lens.request.from.clone(), lens.request.to.clone()));
            let answer = self.history_lens.as_ref().and_then(|lens| {
                lens.result
                    .as_ref()
                    .and_then(|result| history_layer(lens, result))
            });
            let result = self
                .history_lens
                .as_ref()
                .and_then(|lens| lens.result.clone());
            if let (Some((from, to)), Some(result)) = (sides, result) {
                let edge = crate::history::EdgeKey::new(
                    history_revision_id(&from),
                    history_revision_id(&to),
                );
                if matches!(to, diff_engine::DiffSide::WorkingTree) {
                    // Working-tree content lives under the current generation, not
                    // in the immutable revision cache.
                    let key = self.history.working_key();
                    if let Some(layer) = answer.clone() {
                        self.history.set_working_layer(key, layer);
                    }
                    self.history.set_working_result(key, edge, result);
                } else {
                    if let (Some(request), Some(layer)) = (self.history_request.take(), answer) {
                        self.history.apply_answer(request, layer);
                    }
                    // Keep the full answer beside the compact layer so returning to
                    // this focus restores its marks and model with no recompute.
                    self.history.store_lens_result(edge, result);
                }
            }
            let dag = self.history.dag();
            let base = self.expansion.expanded().clone();
            self.history_auto = self
                .history
                .reveal(&dag, &base, HistoryRevealConfig::new(64))
                .revealed;
            self.display_model();
            self.drop_selection_that_left_the_displayed_model(cx);
            self.rebuild_layout();
            self.follow_history_focus();
            cx.notify();
        }
    }

    /// Enter or leave conflict mode. Entering closes diff mode first (the
    /// two modes are mutually exclusive); leaving clears the whole
    /// conflict view. The node selection is untouched either way.
    pub(crate) fn toggle_conflicts(&mut self, cx: &mut Context<Self>) {
        if self.conflict_view.open {
            self.conflict_view = crate::conflict_view::ConflictView::default();
            self.fit_pending = true;
            self.fit_hold = true;
            cx.notify();
            return;
        }
        if self.diff.is_some() {
            self.close_diff(cx);
        }
        self.marquee = None;
        self.conflict_view.open = true;
        self.fit_pending = true;
        self.fit_hold = true;
        cx.notify();
    }

    /// The version stack of the selected conflict, when conflict mode owns the
    /// left slot and a document is loaded. Compare is its own read-only mode and
    /// wins over the conflict left slot, so it never exposes a takeable stack.
    pub fn conflict_stack(&self) -> Option<crate::conflict_view::ConflictStack> {
        if self.diff.is_some() || !self.conflict_view.open {
            return None;
        }
        let document = self.conflict_view.document.as_ref()?;
        let row = self.model.as_ref().and_then(|model| {
            crate::conflict_view::rows(model)
                .iter()
                .find(|row| row.path == document.path)
        });
        Some(match row {
            Some(row) => crate::conflict_view::ConflictStack::for_row(row, document),
            None => crate::conflict_view::ConflictStack::from_document(document),
        })
    }

    /// Whether taking one conflict version is allowed now: conflict mode with a
    /// loaded document, and only for a side (never the base).
    pub fn can_take_conflict_version(&self, version: usize) -> bool {
        self.conflict_stack()
            .is_some_and(|stack| stack.takeable().contains(&version))
    }

    /// Take one conflict version through the existing guarded resolution path.
    /// Returns false, changing nothing, when the version is not takeable now.
    pub fn take_conflict_version(
        &mut self,
        version: usize,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.can_take_conflict_version(version) {
            return false;
        }
        let Some(side) = self
            .conflict_stack()
            .and_then(|stack| stack.side_index(version))
        else {
            return false;
        };
        self.take_conflict_side(side, cx);
        true
    }

    /// Load the conflict document for `path` into the workspace.
    pub(crate) fn select_conflict(&mut self, path: &str, cx: &mut Context<Self>) {
        // Conflict and diff modes are mutually exclusive: entering conflict
        // mode from diff mode must leave diff mode first (which also drops
        // the text-diff viewer), exactly as `toggle_conflicts` does.
        if self.diff.is_some() {
            self.close_diff(cx);
        }
        self.conflict_view.open = true;
        self.conflict_view.selected = Some(path.to_string());
        self.conflict_view.document = None;
        self.conflict_view.error = None;
        self.conflict_view.notice = None;
        let backend = self
            .model
            .as_ref()
            .map(|model| model.vcs)
            .unwrap_or(deccy::vcs::Backend::None);
        let path_var = std::env::var_os("PATH").unwrap_or_default();
        match crate::conflicts::load(&self.root, backend, &path_var, path) {
            Ok(document) => {
                self.conflict_view.region_choices =
                    vec![None; document.regions.len()];
                self.conflict_view.document = Some(document);
            }
            Err(refusal) => {
                self.conflict_view.region_choices = Vec::new();
                self.conflict_view.error = Some(refusal.to_string());
            }
        }
        cx.notify();
    }

    /// Close only the centre conflict workspace; conflict mode stays open.
    pub(crate) fn close_conflict_workspace(&mut self, cx: &mut Context<Self>) {
        self.conflict_view.selected = None;
        self.conflict_view.document = None;
        self.conflict_view.error = None;
        self.conflict_view.notice = None;
        self.conflict_view.region_choices = Vec::new();
        cx.notify();
    }

    /// Open the selected conflict's working file in the editor, when it exists.
    ///
    /// The path is validated with the same rules as `conflicts::load`
    /// (`validate_path`): absolute paths, `..` escapes, symlinked
    /// components, and anything resolving outside the root are refused and
    /// no editor is opened for them.
    pub(crate) fn open_conflict_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = self.conflict_view.selected.clone() else {
            self.conflict_view.notice = Some("select a conflict first".to_string());
            cx.notify();
            return;
        };
        let safe = match crate::conflicts::validate_path(&self.root, &path) {
            Ok(safe) => safe,
            Err(refusal) => {
                let message = format!("cannot open {path} in editor: {}", refusal.reason);
                self.conflict_view.notice = Some(message.clone());
                self.notice = Some(message);
                cx.notify();
                return;
            }
        };
        let full = self.root.join(&safe.relative);
        if full.is_file() {
            self.open_editor(full, window, cx);
        } else {
            self.conflict_view.notice =
                Some(format!("cannot open {path} in editor: file not found"));
            cx.notify();
        }
    }

    /// After a reload, reload a still-listed selected conflict from disk, or
    /// close its workspace with a `resolved <path>` notice when it is gone.
    pub(crate) fn reconcile_conflicts_after_load(&mut self, model: &Model) {
        if !self.conflict_view.open {
            return;
        }
        let Some(path) = self.conflict_view.selected.clone() else {
            return;
        };
        if crate::conflict_view::rows(model)
            .iter()
            .any(|row| row.path == path)
        {
            let path_var = std::env::var_os("PATH").unwrap_or_default();
            match crate::conflicts::load(&self.root, model.vcs, &path_var, &path) {
                Ok(document) => {
                    self.conflict_view.region_choices =
                        vec![None; document.regions.len()];
                    self.conflict_view.document = Some(document);
                    // A written-but-not-resolved failure must survive the
                    // reload it triggers; other stale errors clear on a
                    // successful reload, and the notice is left untouched.
                    if !self
                        .conflict_view
                        .error
                        .as_deref()
                        .is_some_and(|error| error.contains("written but not resolved"))
                    {
                        self.conflict_view.error = None;
                    }
                }
                Err(refusal) => {
                    self.conflict_view.document = None;
                    self.conflict_view.region_choices = Vec::new();
                    self.conflict_view.error = Some(refusal.to_string());
                }
            }
        } else {
            self.conflict_view.selected = None;
            self.conflict_view.document = None;
            self.conflict_view.region_choices = Vec::new();
            self.conflict_view.error = None;
            self.conflict_view.notice = Some(format!("resolved {path}"));
        }
    }

    pub(crate) fn take_conflict_side(&mut self, side_index: usize, cx: &mut Context<Self>) {
        if self.action_task.is_some() || self.agent_is_running() {
            self.conflict_view.notice = None;
            self.conflict_view.error = Some(
                "busy: an action or agent is running; conflict resolution refused".to_string(),
            );
            cx.notify();
            return;
        }
        let Some(path) = self.conflict_view.selected.clone() else {
            self.conflict_view.notice = None;
            self.conflict_view.error = Some("select a conflict first".to_string());
            cx.notify();
            return;
        };
        let Some(backend) = self.model.as_ref().map(|model| model.vcs) else {
            self.conflict_view.notice = None;
            self.conflict_view.error =
                Some("no store loaded; cannot resolve conflicts".to_string());
            cx.notify();
            return;
        };
        let path_var = std::env::var_os("PATH").unwrap_or_default();
        let result =
            crate::conflicts::take_side(&self.root, backend, &path_var, &path, side_index);
        self.apply_conflict_resolution(result, path, cx);
    }

    pub(crate) fn mark_conflict_resolved(&mut self, cx: &mut Context<Self>) {
        if self.action_task.is_some() || self.agent_is_running() {
            self.conflict_view.notice = None;
            self.conflict_view.error = Some(
                "busy: an action or agent is running; conflict resolution refused".to_string(),
            );
            cx.notify();
            return;
        }
        let Some(path) = self.conflict_view.selected.clone() else {
            self.conflict_view.notice = None;
            self.conflict_view.error = Some("select a conflict first".to_string());
            cx.notify();
            return;
        };
        let Some(backend) = self.model.as_ref().map(|model| model.vcs) else {
            self.conflict_view.notice = None;
            self.conflict_view.error =
                Some("no store loaded; cannot resolve conflicts".to_string());
            cx.notify();
            return;
        };
        let path_var = std::env::var_os("PATH").unwrap_or_default();
        let result = crate::conflicts::mark_resolved(&self.root, backend, &path_var, &path);
        self.apply_conflict_resolution(result, path, cx);
    }

    pub(crate) fn resolve_conflict_with_bytes(
        &mut self,
        bytes: Option<Vec<u8>>,
        cx: &mut Context<Self>,
    ) {
        if self.action_task.is_some() || self.agent_is_running() {
            self.conflict_view.notice = None;
            self.conflict_view.error = Some(
                "busy: an action or agent is running; conflict resolution refused".to_string(),
            );
            cx.notify();
            return;
        }
        let Some(path) = self.conflict_view.selected.clone() else {
            self.conflict_view.notice = None;
            self.conflict_view.error = Some("select a conflict first".to_string());
            cx.notify();
            return;
        };
        let Some(backend) = self.model.as_ref().map(|model| model.vcs) else {
            self.conflict_view.notice = None;
            self.conflict_view.error =
                Some("no store loaded; cannot resolve conflicts".to_string());
            cx.notify();
            return;
        };
        let path_var = std::env::var_os("PATH").unwrap_or_default();
        let result = crate::conflicts::resolve_with_bytes(
            &self.root,
            backend,
            &path_var,
            &path,
            bytes.as_deref(),
        );
        self.apply_conflict_resolution(result, path, cx);
    }

    pub(crate) fn set_conflict_region_choice(
        &mut self,
        region_index: usize,
        choice: Option<crate::conflicts::RegionChoice>,
        cx: &mut Context<Self>,
    ) {
        if region_index < self.conflict_view.region_choices.len() {
            self.conflict_view.region_choices[region_index] = choice;
            self.conflict_view.error = None;
            self.conflict_view.notice = None;
            cx.notify();
        }
    }

    pub(crate) fn apply_conflict_regions(&mut self, cx: &mut Context<Self>) {
        if self.action_task.is_some() || self.agent_is_running() {
            self.conflict_view.notice = None;
            self.conflict_view.error = Some(
                "busy: an action or agent is running; conflict resolution refused".to_string(),
            );
            cx.notify();
            return;
        }
        let Some(path) = self.conflict_view.selected.clone() else {
            self.conflict_view.notice = None;
            self.conflict_view.error = Some("select a conflict first".to_string());
            cx.notify();
            return;
        };
        let Some(backend) = self.model.as_ref().map(|model| model.vcs) else {
            self.conflict_view.notice = None;
            self.conflict_view.error =
                Some("no store loaded; cannot resolve conflicts".to_string());
            cx.notify();
            return;
        };
        let Some(document) = self.conflict_view.document.clone() else {
            self.conflict_view.notice = None;
            self.conflict_view.error = Some(format!(
                "incomplete per-region choices: no conflict document loaded for {path}"
            ));
            cx.notify();
            return;
        };
        let merged = match crate::conflicts::resolve_regions(
            &document,
            &self.conflict_view.region_choices,
        ) {
            Ok(bytes) => bytes,
            Err(refusal) => {
                self.conflict_view.notice = None;
                self.conflict_view.error = Some(refusal.to_string());
                cx.notify();
                return;
            }
        };
        // Changed-on-disk guard: reload the file fresh and refuse to
        // overwrite it if it changed (or became unreadable) since load.
        let path_var = std::env::var_os("PATH").unwrap_or_default();
        match crate::conflicts::load(&self.root, backend, &path_var, &path) {
            Ok(fresh) => {
                let unchanged = fresh.kind == crate::conflicts::ConflictContentKind::Text
                    && fresh.raw == document.raw
                    && fresh.regions.len() == document.regions.len();
                if !unchanged {
                    self.conflict_view.notice = None;
                    self.conflict_view.error = Some(format!(
                        "conflict file {path} changed on disk since it was loaded; reloaded the changed file, choose regions again before applying"
                    ));
                    self.conflict_view.region_choices =
                        vec![None; fresh.regions.len()];
                    self.conflict_view.document = Some(fresh);
                    cx.notify();
                    return;
                }
            }
            Err(refusal) => {
                self.conflict_view.notice = None;
                self.conflict_view.error = Some(format!(
                    "conflict file {path} changed on disk and could not be reloaded ({refusal}); reload it and choose regions again before applying"
                ));
                self.conflict_view.region_choices =
                    vec![None; document.regions.len()];
                cx.notify();
                return;
            }
        }
        let result = crate::conflicts::resolve_with_bytes(
            &self.root,
            backend,
            &path_var,
            &path,
            Some(&merged),
        );
        self.apply_conflict_resolution(result, path, cx);
    }

    /// Reload the selected conflict's document from disk without touching
    /// the notice/error the caller just recorded for the outcome.
    fn reload_conflict_document(
        &mut self,
        path: &str,
    ) -> Result<(), deccy::refusal::Refusal> {
        let backend = self
            .model
            .as_ref()
            .map(|model| model.vcs)
            .unwrap_or(deccy::vcs::Backend::None);
        let path_var = std::env::var_os("PATH").unwrap_or_default();
        let document = crate::conflicts::load(&self.root, backend, &path_var, path)?;
        self.conflict_view.region_choices = vec![None; document.regions.len()];
        self.conflict_view.document = Some(document);
        Ok(())
    }

    /// Fold a native resolution outcome into the conflict notice/error,
    /// reload the document when bytes reached disk, and trigger a model
    /// reload whose reconcile finishes the lifecycle (selection clears
    /// with a `resolved <path>` notice once the path leaves the list).
    fn apply_conflict_resolution(
        &mut self,
        result: Result<crate::conflicts::ResolveOutcome, crate::conflicts::ResolveFailure>,
        path: String,
        cx: &mut Context<Self>,
    ) {
        match result {
            Ok(crate::conflicts::ResolveOutcome::Resolved) => {
                self.conflict_view.error = None;
                self.conflict_view.notice = Some(format!("resolved {path}"));
                self.conflict_view.region_choices = Vec::new();
                self.reload(cx);
            }
            Ok(crate::conflicts::ResolveOutcome::Partial { message }) => {
                self.conflict_view.error = None;
                self.conflict_view.notice = Some(message);
                if let Err(refusal) = self.reload_conflict_document(&path) {
                    self.conflict_view.error =
                        Some(format!("could not reload {path}: {refusal}"));
                }
                self.reload(cx);
            }
            Err(failure) => {
                self.conflict_view.notice = None;
                if failure.wrote {
                    let message =
                        format!("{path} written but not resolved: {}", failure.refusal);
                    self.conflict_view.error = Some(message.clone());
                    if let Err(refusal) = self.reload_conflict_document(&path) {
                        self.conflict_view.error = Some(format!(
                            "{message} (could not reload document: {refusal})"
                        ));
                    }
                    self.reload(cx);
                } else {
                    self.conflict_view.error = Some(failure.refusal.to_string());
                }
            }
        }
        cx.notify();
    }

    /// Coalesced background recompute of the live diff.
    ///
    /// The generation moves on every request, so an answer still in flight is stale the moment a
    /// newer one is asked for; only the coalescing slot decides whether a compute starts now.
    pub(crate) fn refresh_diff(&mut self, cx: &mut Context<Self>) {
        match self.diff.as_mut() {
            Some(diff) => {
                diff.generation += 1;
                diff.running = true;
                diff.error = None;
            }
            None => {
                // Nothing to compare: keep the coalescing slot honest and start nothing.
                self.diff_reload.request();
                self.diff_reload.finished();
                return;
            }
        }
        if !self.diff_reload.request() {
            return;
        }
        self.start_diff_compute(cx);
    }

    /// Spawn the background compute for the live request; the generation was already bumped.
    pub(crate) fn start_diff_compute(&mut self, cx: &mut Context<Self>) {
        let root = self.root.clone();
        let path_var = std::env::var_os("PATH").unwrap_or_default();
        let Some(diff) = self.diff.as_mut() else {
            return;
        };
        let generation = diff.generation;
        // The default side is resolved once, by the compute that owns this generation; a
        // follow-up must compare what the state asks for now, not the default again.
        let resolve_default = std::mem::replace(&mut diff.resolve_default, false);
        let request = diff.request.clone();
        self.diff_task = Some(cx.spawn(async move |this, cx| {
            let (request, outcome) = cx
                .background_executor()
                .spawn(async move {
                    let request = if resolve_default {
                        diff_engine::DiffRequest {
                            from: revisions::default_from(&root, &path_var),
                            to: diff_engine::DiffSide::WorkingTree,
                        }
                    } else {
                        request
                    };
                    let outcome = diff_engine::compute(&root, &path_var, &request);
                    (request, outcome)
                })
                .await;
            this.update(cx, |view, cx| {
                view.diff_task = None;
                view.apply_diff(generation, request, outcome, cx);
                cx.notify();
            })
            .ok();
        }));
    }

    /// Exchange the two sides of the live comparison and recompute once.
    pub(crate) fn swap_diff_sides(&mut self, cx: &mut Context<Self>) {
        if let Some(diff) = self.diff.as_mut() {
            std::mem::swap(&mut diff.request.from, &mut diff.request.to);
            diff.resolve_default = false;
        }
        // A swap is a user-initiated change of basis, so the new side's graph is refitted.
        self.diff_refit = true;
        self.refresh_diff(cx);
        cx.notify();
    }

    /// Point one history target side at `value` and recompute. Assigning a side drops
    /// the relocated marker (`history_target` back to `None`), so the next history-row
    /// click previews instead of assigning. An empty revision names nothing and is
    /// refused unchanged.
    pub(crate) fn set_diff_side(
        &mut self,
        target: crate::diff_view::DiffTarget,
        value: diff_engine::DiffSide,
        cx: &mut Context<Self>,
    ) {
        let Some(diff) = self.diff.as_mut() else {
            return;
        };
        if let diff_engine::DiffSide::Revision(revision) = &value {
            if revision.trim().is_empty() {
                return;
            }
        }
        match target {
            crate::diff_view::DiffTarget::From => diff.request.from = value,
            crate::diff_view::DiffTarget::To => diff.request.to = value,
        }
        diff.history_target = None;
        diff.resolve_default = false;
        self.diff_refit = true;
        self.refresh_diff(cx);
        cx.notify();
    }

    /// Preview one history entry's edits: compare its first parent against the entry
    /// itself. A root entry has no parent to compare against and changes nothing.
    pub(crate) fn preview_history_revision(
        &mut self,
        revision: String,
        parents: Vec<String>,
        cx: &mut Context<Self>,
    ) {
        let Some(diff) = self.diff.as_mut() else {
            return;
        };
        let Some(parent) = parents.first() else {
            cx.notify();
            return;
        };
        diff.request.from = diff_engine::DiffSide::Revision(parent.clone());
        diff.request.to = diff_engine::DiffSide::Revision(revision);
        diff.history_target = None;
        diff.resolve_default = false;
        self.diff_refit = true;
        self.refresh_diff(cx);
        cx.notify();
    }

    /// Preview the working tree's edits against the previous change: `HEAD` for git,
    /// the working-copy change's parent (`@-`) for jj, whose `@` row is the working
    /// tree itself. With no listed history there is nothing to compare against.
    pub(crate) fn preview_working_tree(&mut self, cx: &mut Context<Self>) {
        let Some(diff) = self.diff.as_mut() else {
            return;
        };
        let entries = match diff.revisions.clone() {
            Some(Ok(entries)) => entries,
            _ => {
                cx.notify();
                return;
            }
        };
        let Some(first) = entries.first() else {
            cx.notify();
            return;
        };
        let from_revision = if first.change_id.is_some() {
            first
                .parents
                .first()
                .cloned()
                .or_else(|| entries.get(1).map(|entry| entry.revision.clone()))
        } else {
            Some(first.revision.clone())
        };
        let Some(from_revision) = from_revision else {
            cx.notify();
            return;
        };
        diff.request.from = diff_engine::DiffSide::Revision(from_revision);
        diff.request.to = diff_engine::DiffSide::WorkingTree;
        diff.history_target = None;
        diff.resolve_default = false;
        self.diff_refit = true;
        self.refresh_diff(cx);
        cx.notify();
    }

    /// List the repository's revisions in the background, filling the history half when
    /// the answer lands. A listing already in flight is left alone.
    pub(crate) fn start_revisions_listing(&mut self, cx: &mut Context<Self>) {
        let root = self.root.clone();
        let path = std::env::var_os("PATH").unwrap_or_default();
        let Some(diff) = self.diff.as_mut() else {
            return;
        };
        if self.diff_revisions_task.is_some() {
            return;
        }
        diff.revisions = None;
        self.diff_revisions_task = Some(cx.spawn(async move |this, cx| {
            let listed = cx
                .background_executor()
                .spawn(async move {
                    revisions::list(deccy::vcs::detect(&root, &path), &root, &path, 0)
                })
                .await;
            this.update(cx, |view, cx| {
                view.diff_revisions_task = None;
                if let Some(diff) = view.diff.as_mut() {
                    diff.revisions = Some(listed);
                }
                if view.fit_pending {
                    view.fit_hold = true;
                }
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    /// Apply one finished compute; a stale generation writes nothing.
    pub(crate) fn apply_diff(
        &mut self,
        generation: u64,
        request: diff_engine::DiffRequest,
        outcome: Result<diff_engine::DiffResult, diff_engine::DiffError>,
        cx: &mut Context<Self>,
    ) {
        let applied = match self.diff.as_mut() {
            Some(diff) => {
                if generation == diff.generation {
                    diff.request = request;
                    diff.resolve_default = false;
                }
                diff.accept(generation, outcome)
            }
            None => false,
        };
        if applied {
            // The answer owns the cached text diffs too: every one of them was read from the
            // comparison this one replaces, so the cache, the expanded keys and the load still
            // in flight for them go with it.
            if let Some(diff) = self.diff.as_mut() {
                diff.text.clear();
            }
            self.diff_text_viewer = None;
            self.diff_text_task = None;
            self.diff_text_key = None;
            self.diff_text_queue.clear();
            // The answer owns the projection: a result adds the removed cards, a refusal drops
            // them again — and a selection naming a card the new projection dropped goes too.
            // Only a compute the user asked for refits the graph.
            self.display_model();
            self.drop_selection_that_left_the_displayed_model(cx);
            self.rebuild_layout();
            if std::mem::take(&mut self.diff_refit) {
                self.fit_pending = true;
                self.fit_hold = true;
            }
            match self.diff.as_ref().and_then(|diff| diff.error.clone()) {
                Some(text) => {
                    self.notice = Some(text.clone());
                    self.diff_refusal = Some(text.clone());
                    self.runs.push(Run {
                        label: "diff".into(),
                        argv: vec![],
                        exit: None,
                        stdout: String::new(),
                        stderr: text,
                    });
                    self.drawer_open = true;
                }
                None => {
                    // A recompute that answers clears the notice its own refusal wrote, and
                    // leaves any other notice alone.
                    if self.notice == self.diff_refusal {
                        self.notice = None;
                    }
                    self.diff_refusal = None;
                    // A selection the new projection still holds must describe the record the
                    // displayed model carries now, not the one the replaced answer left behind.
                    if self.selected.is_some() {
                        self.refresh_extras(cx);
                    }
                }
            }
            cx.notify();
        }
        // The coalescing slot belongs to the task, not to its answer: a stale outcome still
        // releases it, and a queued follow-up starts with the newest generation and request.
        if self.diff_reload.finished() {
            self.refresh_diff(cx);
        }
    }

    /// Open the centre text-diff viewer for `key`, starting its load when it has none.
    ///
    /// A dirty open editor refuses exactly as `open_editor` refuses a replacement; a clean
    /// editor is closed first so the viewer takes the centre. Opening an already-ready key
    /// just shows it; opening while another key loads queues this one behind it.
    pub(crate) fn open_text_diff(&mut self, key: String, cx: &mut Context<Self>) {
        if self.diff.is_none() {
            return;
        }
        if let Some(session) = self.editor.as_ref() {
            if crate::editor::replace_decision(session.is_dirty())
                == crate::editor::ReplaceDecision::Refuse
            {
                self.notice = Some("unsaved changes: save or close the editor first".into());
                self.toast = None;
                cx.notify();
                return;
            }
            self.close_editor(cx);
        }
        self.diff_text_viewer = Some(key.clone());
        self.ensure_text_load_for(TextDiffOwner::Compare, key, cx);
        cx.notify();
    }

    /// Open the centre text-diff viewer for a history-lens key. The history lens keeps its
    /// own text map but shares the one in-flight slot and queue with Compare.
    fn open_history_text_diff(&mut self, key: String, cx: &mut Context<Self>) {
        if self.history_lens.is_none() {
            return;
        }
        if let Some(session) = self.editor.as_ref() {
            if crate::editor::replace_decision(session.is_dirty())
                == crate::editor::ReplaceDecision::Refuse
            {
                self.notice = Some("unsaved changes: save or close the editor first".into());
                self.toast = None;
                cx.notify();
                return;
            }
            self.close_editor(cx);
        }
        self.diff_text_viewer = Some(key.clone());
        self.ensure_text_load_for(TextDiffOwner::History, key, cx);
        cx.notify();
    }

    /// Close the centre text-diff viewer, returning the centre to the graph. A key still
    /// queued behind an in-flight load is dropped from the queue; the in-flight load itself
    /// may finish and cache its answer.
    pub(crate) fn close_text_diff(&mut self, cx: &mut Context<Self>) {
        let closed = self.diff_text_viewer.take();
        if let Some(key) = closed {
            self.diff_text_queue.retain(|queued| queued != &key);
        }
        cx.notify();
    }

    /// Start (or queue behind the in-flight) the load for one viewer key that has no answer yet.
    fn ensure_text_load_for(&mut self, owner: TextDiffOwner, key: String, cx: &mut Context<Self>) {
        let in_flight = self.diff_text_key.as_deref() == Some(key.as_str())
            || self.diff_text_queue.contains(&key);
        let state = self
            .text_owner_state(owner)
            .and_then(|diff| diff.text.get(&key))
            .cloned();
        match state {
            Some(TextDiffState::Ready(_) | TextDiffState::Failed(_)) => return,
            Some(TextDiffState::Loading) if in_flight => return,
            _ => {}
        }
        let Some(diff) = self.text_owner_state_mut(owner) else {
            return;
        };
        diff.text.insert(key.clone(), TextDiffState::Loading);
        if self.diff_text_task.is_some() || self.diff_text_key.is_some() {
            if !self.diff_text_queue.contains(&key) {
                self.diff_text_queue.push_back(key);
            }
        } else {
            self.start_text_load_for(owner, key, cx);
            self.drain_text_loads(cx);
        }
    }

    /// Spawn one text load for `owner`; only its own key may later write the answer back.
    fn start_text_load_for(&mut self, owner: TextDiffOwner, key: String, cx: &mut Context<Self>) {
        let Some(diff) = self.text_owner_state(owner) else {
            return;
        };
        let generation = diff.generation;
        let result = diff.result.clone();
        let root = self.root.clone();
        let path_var = std::env::var_os("PATH").unwrap_or_default();
        let Some(load) = text_load(&key, result.as_deref(), root, path_var) else {
            // No side holds this key: an unanswerable load must end as a refusal, never as a
            // `Loading` entry with no task to resolve it. No slot is claimed here, so the
            // caller's drain loop moves straight on to the next queued key.
            self.write_text_state(
                owner,
                generation,
                key,
                TextDiffState::Failed("no comparison yet: cannot load this text diff".into()),
            );
            return;
        };
        self.diff_text_key = Some(key.clone());
        self.diff_text_task = Some(cx.spawn(async move |this, cx| {
            let state = cx
                .background_executor()
                .spawn(async move { load_text_diff(load) })
                .await;
            this.update(cx, move |view, cx| {
                view.text_load_finished(owner, generation, key, state, cx);
                cx.notify();
            })
            .ok();
        }));
    }

    /// Keep starting queued loads while the slot is free, whatever the previous key did.
    ///
    /// A refused key writes its `Failed` state without claiming the slot, so it cannot hold up
    /// the keys behind it. When the loop ends the queue is empty and, unless a load was
    /// started, no key or task owns the slot either.
    fn drain_text_loads(&mut self, cx: &mut Context<Self>) {
        while self.diff_text_task.is_none() && self.diff_text_key.is_none() {
            let Some(next) = self.diff_text_queue.pop_front() else {
                break;
            };
            let Some(owner) = self.text_owner_for_key(&next) else {
                continue;
            };
            self.start_text_load_for(owner, next, cx);
        }
    }

    /// Retire one finished load and start the oldest queued one, keeping each key's bytes apart.
    fn text_load_finished(
        &mut self,
        owner: TextDiffOwner,
        generation: u64,
        key: String,
        state: TextDiffState,
        cx: &mut Context<Self>,
    ) {
        // A dropped or superseded load owns no cache entry, even when its executor job had
        // already started before the field was cleared.
        if self.diff_text_key.as_deref() != Some(key.as_str()) {
            return;
        }
        self.diff_text_task = None;
        self.diff_text_key = None;
        self.apply_text_diff_for(owner, generation, key.clone(), state, cx);
        // A generation bump made this answer stale. Retry the still-expanded key at the newest
        // generation rather than leaving it `Loading` until somebody collapses and expands it.
        let current = self.text_owner_state(owner).map(|diff| diff.generation);
        if let Some(current) = current {
            if generation != current && !self.diff_text_queue.contains(&key) {
                self.diff_text_queue.push_front(key);
            }
        }
        self.drain_text_loads(cx);
    }

    /// Apply one finished text-diff load; a stale generation writes nothing.
    pub(crate) fn apply_text_diff(
        &mut self,
        generation: u64,
        key: String,
        state: TextDiffState,
        cx: &mut Context<Self>,
    ) {
        if let Some(diff) = self.diff.as_mut() {
            if generation == diff.generation {
                diff.text.insert(key, state);
                cx.notify();
            }
        }
    }

    /// Apply one finished load to the owner that started it; a stale generation writes nothing.
    fn apply_text_diff_for(
        &mut self,
        owner: TextDiffOwner,
        generation: u64,
        key: String,
        state: TextDiffState,
        cx: &mut Context<Self>,
    ) {
        match owner {
            TextDiffOwner::Compare => self.apply_text_diff(generation, key, state, cx),
            TextDiffOwner::History => {
                if self.write_text_state(owner, generation, key, state) {
                    cx.notify();
                }
            }
        }
    }

    /// Write one text state into `owner`'s map when `generation` is still current.
    fn write_text_state(
        &mut self,
        owner: TextDiffOwner,
        generation: u64,
        key: String,
        state: TextDiffState,
    ) -> bool {
        let Some(diff) = self.text_owner_state_mut(owner) else {
            return false;
        };
        if generation != diff.generation {
            return false;
        }
        diff.text.insert(key, state);
        true
    }

    /// The comparison state behind one text-diff owner.
    fn text_owner_state(&self, owner: TextDiffOwner) -> Option<&DiffState> {
        match owner {
            TextDiffOwner::Compare => self.diff.as_ref(),
            TextDiffOwner::History => self.history_lens.as_ref(),
        }
    }

    /// The comparison state behind one text-diff owner, mutably.
    fn text_owner_state_mut(&mut self, owner: TextDiffOwner) -> Option<&mut DiffState> {
        match owner {
            TextDiffOwner::Compare => self.diff.as_mut(),
            TextDiffOwner::History => self.history_lens.as_mut(),
        }
    }

    /// Which owner a queued key belongs to: Compare first, then the history lens.
    fn text_owner_for_key(&self, key: &str) -> Option<TextDiffOwner> {
        let loading = |diff: &DiffState| matches!(diff.text.get(key), Some(TextDiffState::Loading));
        if self.diff.as_ref().is_some_and(loading) {
            Some(TextDiffOwner::Compare)
        } else if self.history_lens.as_ref().is_some_and(loading) {
            Some(TextDiffOwner::History)
        } else {
            None
        }
    }

    /// Best-effort save of the current settings document to the store.
    pub(crate) fn persist_settings(&mut self) {
        let settings_path = settings::path(&self.root);
        if let Some(parent) = settings_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Err(error) = std::fs::write(&settings_path, settings::render(&self.settings)) {
            self.notice = Some(format!("could not save {}: {error}", settings_path.display()));
        }
    }

    /// Drop every manual card centre, restore the automatic layout and refit once.
    pub(crate) fn reset_positions(&mut self, cx: &mut Context<Self>) {
        self.positions.clear();
        self.rebuild_layout();
        self.fit_pending = true;
        cx.notify();
    }

    /// Start the store watcher once the window gives us a task context. If `.deccy/nodes` is
    /// missing, remember the failure so render does not retry on every frame; a successful load
    /// clears that flag.
    fn start_watch(&mut self, cx: &mut Context<Self>) {
        if self.watcher.is_some() || self.watch_task.is_some() || self.watch_failed {
            return;
        }
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        match watch::spawn(&self.root, tx) {
            Ok(watcher) => self.watcher = Some(watcher),
            Err(_) => {
                self.watch_failed = true;
                return;
            }
        }
        self.watch_task = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(debounce_interval()).await;
                if rx.try_iter().next().is_none() {
                    continue;
                }
                // Let a save's burst settle, then drain it into one coalesced reload.
                cx.background_executor().timer(debounce_interval()).await;
                rx.try_iter().for_each(drop);
                if this.update(cx, |view, cx| view.reload(cx)).is_err() {
                    break;
                }
            }
        }));
    }


    /// Open `path` in the gpui code editor, replacing the graph pane.
    pub(crate) fn open_editor(
        &mut self,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(session) = self.editor.as_ref() {
            if crate::editor::replace_decision(session.is_dirty())
                == crate::editor::ReplaceDecision::Refuse
            {
                self.notice = Some("unsaved changes: save or close the editor first".into());
                self.toast = None;
                cx.notify();
                return;
            }
        }
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) => {
                self.notice = Some(format!("could not read {}: {error}", path.display()));
                cx.notify();
                return;
            }
        };
        // Drop the old subscription and session before the replacement is built.
        self.editor_sub = None;
        self.editor = None;
        let session = crate::editor::Session::open(path.clone(), text, window, cx);
        self.editor_sub = Some(cx.subscribe(session.state(), |view, _, _: &InputEvent, cx| {
            view.editor_changed(cx);
        }));
        session.focus(window, cx);
        self.editor = Some(session);
        self.editor_focus = false;
        self.diff_text_viewer = None;
        self.notice = None;
        self.search.active = false;
        self.filters_open = false;
        self.settings_open = false;
        self.clear_settings_command_state();
        self.terminal_focused = false;
        self.toast = Some(format!("editing {}", path.display()));
        cx.notify();
    }

    /// Repaint only when the dirty marker actually changes; clear a stale notice when clean.
    fn editor_changed(&mut self, cx: &mut Context<Self>) {
        let Some(session) = self.editor.as_mut() else {
            return;
        };
        let changed = session.refresh_dirty(cx);
        if !session.is_dirty() {
            self.notice = None;
        }
        if changed {
            cx.notify();
        }
    }

    pub(crate) fn save_editor(&mut self, cx: &mut Context<Self>) {
        // A historical focus is a read-only lens: saving would write the working
        // tree behind the revision the canvas is showing. Compare keeps its own
        // revision-basis editing behaviour, so the guard is the history lens'.
        if self.diff.is_none() && !self.can_mutate() {
            self.notice = Some(
                "the history lens is showing a revision — return to the working tree first"
                    .to_string(),
            );
            cx.notify();
            return;
        }
        let Some(session) = self.editor.as_mut() else {
            return;
        };
        match session.save(cx) {
            Ok(()) => {
                let label = session.path().display().to_string();
                self.notice = None;
                self.toast = Some(format!("saved {label}"));
                self.reload(cx);
            }
            Err(error) => self.notice = Some(error),
        }
        cx.notify();
    }

    pub(crate) fn request_close_editor(&mut self, cx: &mut Context<Self>) {
        let decision = {
            let Some(session) = self.editor.as_ref() else {
                return;
            };
            crate::editor::esc_action(session.is_dirty(), session.warn())
        };
        match decision {
            crate::editor::Esc::Warn => {
                if let Some(session) = self.editor.as_mut() {
                    session.arm_warning();
                }
                self.notice = Some(crate::editor::UNSAVED_NOTICE.into());
                self.toast = None;
            }
            crate::editor::Esc::Close => self.close_editor(cx),
        }
        cx.notify();
    }

    /// `⌘q` follows the same confirm-then-proceed rule as `Esc`, and guards a running agent.
    fn request_quit(&mut self, cx: &mut Context<Self>) {
        let (dirty, warned) = self
            .editor
            .as_ref()
            .map(|session| (session.is_dirty(), session.warn()))
            .unwrap_or((false, false));
        let editor_decision = self
            .editor
            .as_ref()
            .map(|session| crate::editor::quit_action(session.is_dirty(), session.warn()));
        match agent_ui::quit_decision(
            dirty,
            warned,
            self.agent_is_running(),
            self.agent_quit_armed,
        ) {
            QuitDecision::Warn => match editor_decision {
                Some(crate::editor::Esc::Warn) => {
                    if let Some(session) = self.editor.as_mut() {
                        session.arm_warning();
                    }
                    self.notice = Some(crate::editor::UNSAVED_QUIT_NOTICE.into());
                    self.toast = None;
                    cx.notify();
                }
                None | Some(crate::editor::Esc::Close) => {
                    self.agent_quit_armed = true;
                    self.notice = Some(AGENT_QUIT_NOTICE.into());
                    self.toast = None;
                    cx.notify();
                }
            },
            QuitDecision::Quit => cx.quit(),
            QuitDecision::KillAndQuit => {
                self.cancel_agent(cx);
                cx.quit();
            }
        }
    }

    pub(crate) fn toggle_editor_wrap(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = self.editor.as_mut() else {
            return;
        };
        session.toggle_wrap(window, cx);
        let state = if session.wrap_enabled() { "on" } else { "off" };
        self.toast = Some(format!("wrap {state}"));
        cx.notify();
    }

    /// Toggle soft line wrapping in the centre text-diff viewer. Only active while a
    /// text diff is open, so `alt-z` stays the editor's shortcut everywhere else.
    pub(crate) fn toggle_diff_text_wrap(&mut self, cx: &mut Context<Self>) {
        if self.diff_text_viewer.is_none() {
            return;
        }
        self.diff_text_wrap = !self.diff_text_wrap;
        let state = if self.diff_text_wrap { "on" } else { "off" };
        self.toast = Some(format!("wrap {state}"));
        cx.notify();
    }

    /// Drop the gpui session and hand focus back to the rest of the window.
    fn close_editor(&mut self, cx: &mut Context<Self>) {
        self.editor_sub = None;
        self.editor = None;
        self.editor_focus = true;
        self.notice = None;
        cx.notify();
    }

    /// Graph geometry: the measured graph underlay (`graph_pane_bounds`,
    /// recorded on prepaint). Before its first prepaint, fall back to the
    /// full graph area between the toolbar and the status bar.
    pub(crate) fn pane_size(&self, window: &mut Window, _cx: &App) -> (f32, f32) {
        if let Some(bounds) = self.graph_pane_bounds {
            (f32::from(bounds.size.width), f32::from(bounds.size.height))
        } else {
            let viewport = window.viewport_size();
            (
                f32::from(viewport.width),
                f32::from(viewport.height) - theme::TOOLBAR_H - theme::STATUS_H,
            )
        }
    }

    /// Centre the viewport on one card, using the measured centre pane. Shared by the
    /// `Enter` key and the card context menu so both move the graph identically.
    pub(crate) fn centre_on(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let rect = self.layout.as_ref().and_then(|layout| {
            layout
                .cards
                .iter()
                .find(|card| card.id == id)
                .map(|card| card.rect)
        });
        if let Some(rect) = rect {
            self.viewport = self.viewport.centred_on(&rect, Self::pane_size(self, window, cx));
            cx.notify();
        }
    }

    /// The visible graph-node order shared by every selection operation: `model.order`
    /// filtered to real nodes (ghosts/unknowns excluded) and, while connectors are hidden,
    /// excluding connector nodes.
    pub(crate) fn visible_order(&self) -> Vec<String> {
        let Some(model) = self.model.as_ref() else {
            return Vec::new();
        };
        let expansion = self.expansion.union(&self.history_auto);
        let key = (
            model.order.as_ptr() as usize,
            model.order.len(),
            model.edges.as_ptr() as usize,
            model.edges.len(),
            self.expansion.revision(),
            self.hide_connectors,
        );
        if let Some(cached) = self.visible_order_cache.borrow().as_ref() {
            if cached.model_order == key.0
                && cached.model_order_len == key.1
                && cached.model_edges == key.2
                && cached.model_edges_len == key.3
                && cached.expansion_rev == key.4
                && cached.hide_connectors == key.5
                && cached.history_auto == self.history_auto
            {
                return cached.order.clone();
            }
        }
        let visible = crate::expansion::effective_visible_nodes(
            model,
            &expansion,
            self.hide_connectors,
            self.diff.is_some(),
        );
        let order = visible_order_from(model, &visible);
        *self.visible_order_cache.borrow_mut() = Some(VisibleOrderCache {
            model_order: key.0,
            model_order_len: key.1,
            model_edges: key.2,
            model_edges_len: key.3,
            expansion_rev: key.4,
            hide_connectors: key.5,
            history_auto: self.history_auto.clone(),
            order: order.clone(),
        });
        order
    }

    /// Reconcile the multi-selection state with a direct assignment to `self.selected`.
    /// A changed primary is treated as a fresh single selection so direct test/setup
    /// assignments never inherit stale extras or anchors.
    pub(crate) fn sync_selection_from_selected(&mut self) {
        if self.selection.primary != self.selected {
            self.selection.primary = self.selected.clone();
            self.selection.extras.clear();
            self.selection.anchor = self.selected.clone();
        }
        if self.selected.is_none() {
            self.selection.clear();
        }
    }

    /// A read-only view of the selection with `self.selected` as the authoritative primary.
    fn effective_selection(&self) -> Selection {
        let mut selection = self.selection.clone();
        if selection.primary != self.selected {
            selection.primary = self.selected.clone();
            selection.extras.clear();
            selection.anchor = self.selected.clone();
        }
        if self.selected.is_none() {
            selection.clear();
        }
        selection
    }

    /// Selected ids in stable visible/store order (extras included).
    pub(crate) fn selected_ids(&self) -> Vec<String> {
        let order = self.visible_order();
        self.effective_selection().ids_in_order(&order)
    }

    /// Whether `id` is the primary or an extra selected node.
    pub(crate) fn is_selected(&self, id: &str) -> bool {
        self.effective_selection().contains(id)
    }

    /// The count shown on the card context menu's `ask agent (N)…` item: the
    /// whole selection when the right-clicked card is part of it, otherwise 1.
    pub(crate) fn agent_ask_count(&self, id: &str) -> usize {
        if self.is_selected(id) {
            self.selected_ids().len().max(1)
        } else {
            1
        }
    }

    /// Plain selection: replace the whole selection with an eligible node and anchor there.
    /// An ineligible id (unknown, ghost or hidden connector) is a no-op.
    pub(crate) fn select_toggle(&mut self, id: String, cx: &mut Context<Self>) {
        if self.diff.is_some() {
            self.select(id, cx);
            return;
        }
        self.sync_selection_from_selected();
        let order = self.visible_order();
        if !order.iter().any(|item| item == &id) {
            return;
        }
        self.clear_agent_composer_error();
        let before = self.selected.clone();
        self.selection.toggle(&id, &order);
        self.selected = self.selection.primary.clone();
        if self.selected.is_none() {
            self.clear_extras();
        } else if self.selected != before {
            self.refresh_extras(cx);
        }
        cx.notify();
    }

    /// Shift-range selection from the anchor to `id`, unioned with the current selection.
    pub(crate) fn select_extend(&mut self, id: String, cx: &mut Context<Self>) {
        if self.diff.is_some() {
            self.select(id, cx);
            return;
        }
        self.sync_selection_from_selected();
        let order = self.visible_order();
        if !order.iter().any(|item| item == &id) {
            return;
        }
        self.clear_agent_composer_error();
        let before = self.selected.clone();
        self.selection.extend(&id, &order);
        self.selected = self.selection.primary.clone();
        if self.selected.is_none() {
            self.clear_extras();
        } else if self.selected != before {
            self.refresh_extras(cx);
        }
        cx.notify();
    }

    /// Drop the whole selection (primary, extras and anchor) and its prose extras.
    pub(crate) fn clear_selection(&mut self, cx: &mut Context<Self>) {
        self.selection.clear();
        self.selected = None;
        self.clear_extras();
        self.clear_agent_composer_error();
        cx.notify();
    }

    pub(crate) fn clear_extras(&mut self) {
        self.prose = None;
        self.prose_view = None;
        self.prose_error = None;
    }

    /// Read the selected node's per-node extras; never read during reload.
    pub(crate) fn refresh_extras(&mut self, cx: &mut Context<Self>) {
        self.prose = None;
        self.prose_error = None;
        let Some(model) = self.model.as_ref() else {
            self.prose_view = None;
            return;
        };
        let Some(id) = self.selected.as_deref() else {
            self.prose_view = None;
            return;
        };
        let Some(node) = model.nodes.get(id) else {
            self.prose_view = None;
            return;
        };
        let pointer = node.rationale.as_deref();
        let path = pointer.map(|pointer| model.root.join(".deccy").join(pointer));
        // A revision card has no file to read: its prose lives in the answered comparison's
        // snapshots. The to side wins for a node it owns; a removed card reads the from side.
        // `None` bytes mean the pointer had no prose, never an error.
        let read = match (self.basis(), self.shows_working_tree()) {
            (Basis::WorkingTree, true) => panels::read_rationale(&model.root, pointer),
            _ => {
                let result = self.diff.as_ref().and_then(|diff| diff.result.as_ref());
                let entry = result
                    .and_then(|result| result.to_snapshot.node(id))
                    .or_else(|| result.and_then(|result| result.from_snapshot.node(id)));
                let snapshot_bytes = entry.and_then(|entry| entry.node.rationale.clone());
                Ok(snapshot_bytes.map(|bytes| String::from_utf8_lossy(&bytes).into_owned()))
            }
        };
        match read {
            Ok(text) => {
                self.prose = text;
                let markdown_path = path.filter(|path| crate::prose::prose_is_markdown(path));
                if let (Some(source), Some(path)) = (&self.prose, markdown_path) {
                    let unchanged = self.prose_view.as_ref().is_some_and(|prose| {
                        prose.path == path && prose.source.as_str() == source.as_str()
                    });
                    if !unchanged {
                        let state = cx.new(|cx| TextViewState::markdown(source, cx));
                        self.prose_view = Some(ProseView {
                            path,
                            source: source.clone(),
                            state,
                        });
                    }
                } else {
                    self.prose_view = None;
                }
            }
            Err(error) => {
                self.prose_error = Some(error);
                self.prose_view = None;
            }
        }
    }

    fn cycle_search(&mut self, forward: bool, cx: &mut Context<Self>) {
        self.refresh_search_expansion(cx);
        let matches: Vec<String> = self.model.as_ref().map_or_else(Vec::new, |model| {
            panels::search_matches(model, &self.search.query)
                .into_iter()
                .filter(|id| {
                    !self.hide_connectors
                        || !model.nodes.get(id).is_some_and(|node| {
                            node.kind == deccy::record::Kind::Connector
                        })
                })
                .collect()
        });
        if let Some(id) = panels::cycle_match(self.selected.as_deref(), &matches, forward) {
            self.select(id, cx);
        } else {
            cx.notify();
        }
    }

    /// Hand the keyboard to the open editor, or back to the root view when none is open.
    pub(crate) fn focus_keys(&self, window: &mut Window, cx: &mut App) {
        if let Some(session) = self.editor.as_ref() {
            session.focus(window, cx);
        } else {
            window.focus(&self.focus, cx);
        }
    }

    /// Open or close the terminal drawer; shared by the keyboard and the drawer toggle.
    fn toggle_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.drawer_open && self.drawer_tab == DrawerTab::Terminal {
            self.drawer_open = false;
            self.terminal_focused = false;
            self.focus_keys(window, cx);
        } else {
            self.drawer_open = true;
            self.drawer_tab = DrawerTab::Terminal;
            self.terminal_focused = true;
            window.focus(&self.focus, cx);
        }
        cx.notify();
    }

    /// Mode-aware key handling on the focused root; viewer commands arrive as actions.
    fn on_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = event.keystroke.key.as_str();
        let modifiers = event.keystroke.modifiers;

        // cmd-q must quit even when the terminal owns the rest of the keyboard.
        if modifiers.platform && key == "q" {
            return;
        }

        // Ctrl-` (VSCode's terminal toggle) works from every mode: it opens and focuses
        // the terminal, switches back to the terminal tab, or closes the drawer.
        let backquote =
            key == "`" || event.keystroke.key_char.as_deref() == Some("`");
        if modifiers.control && backquote && !modifiers.platform && !modifiers.alt {
            let open = !(self.drawer_open && self.drawer_tab == DrawerTab::Terminal);
            self.toggle_terminal(window, cx);
            // Reapply the same target; the helper already made the state change.
            if open {
                self.drawer_open = true;
                self.drawer_tab = DrawerTab::Terminal;
                self.terminal_focused = true;
                window.focus(&self.focus, cx);
            } else {
                self.drawer_open = false;
                self.terminal_focused = false;
            }
            cx.notify();
            cx.stop_propagation();
            return;
        }

        // The editor owns typing, selection and navigation. The root may hold focus while
        // it is open, so handle the editor's shortcuts here as well as on the element tree.
        if self.editor.is_some() && !self.terminal_focused {
            match key {
                "escape" => self.request_close_editor(cx),
                "s" if modifiers.platform && !modifiers.alt && !modifiers.control => self.save_editor(cx),
                "z" if modifiers.alt && !modifiers.platform => self.toggle_editor_wrap(window, cx),
                _ => {}
            }
            return;
        }

        if key == "escape"
            && !modifiers.platform
            && !modifiers.alt
            && !modifiers.control
            && self.diff_text_viewer.is_some()
        {
            self.close_text_diff(cx);
            cx.stop_propagation();
            return;
        }

        // The conflict workspace takes the next Escape (after the editor and
        // the text-diff viewer above), before the terminal/search handling:
        // closing it leaves conflict mode open and the node selection alone.
        if key == "escape"
            && !modifiers.platform
            && !modifiers.alt
            && !modifiers.control
            && self.conflict_view.open
            && self.conflict_view.selected.is_some()
        {
            self.close_conflict_workspace(cx);
            cx.stop_propagation();
            return;
        }

        // A pinned history tooltip takes the first Escape, without leaving diff mode.
        if key == "escape"
            && !modifiers.platform
            && !modifiers.alt
            && !modifiers.control
            && self.history_pin.is_some()
        {
            self.history_pin = None;
            cx.notify();
            cx.stop_propagation();
            return;
        }

        if key == "z"
            && modifiers.alt
            && !modifiers.platform
            && !self.terminal_focused
            && self.diff_text_viewer.is_some()
        {
            self.toggle_diff_text_wrap(cx);
            cx.stop_propagation();
            return;
        }

        if self.terminal_focused {
            match key {
                "escape" => {
                    self.terminal_focused = false;
                    self.focus_keys(window, cx);
                    cx.notify();
                    cx.stop_propagation();
                    return;
                }
                "v" if modifiers.platform || (cfg!(not(target_os = "macos")) && modifiers.control) => {
                    let pasted = cx
                        .read_from_clipboard()
                        .and_then(|item| item.text())
                        .map(|text| text.into_bytes());
                    if let (Some(bytes), Some(terminal)) = (pasted, self.terminal.as_mut()) {
                        self.terminal_scroll = 0;
                        self.terminal_scroll_rem = 0.;
                        terminal.scroll_to(0);
                        let _ = terminal.write(&bytes);
                    }
                    cx.stop_propagation();
                    return;
                }
                "c" if (modifiers.platform
                    || (cfg!(not(target_os = "macos")) && modifiers.control))
                    && self.terminal_selection.is_some() =>
                {
                    if let (Some(sel), Some(session)) =
                        (self.terminal_selection, self.terminal.as_ref())
                    {
                        let text = terminal::selected_text(session.screen(), &sel);
                        cx.write_to_clipboard(ClipboardItem::new_string(text));
                        cx.stop_propagation();
                        return;
                    }
                }
                _ => {}
            }
            if let Some(terminal) = self.terminal.as_mut() {
                if let Some(bytes) = terminal::encode_key(
                    key,
                    event.keystroke.key_char.as_deref(),
                    modifiers.control,
                    modifiers.alt,
                    modifiers.platform,
                ) {

                    self.terminal_selection = None;                    self.terminal_scroll = 0;
                    self.terminal_scroll_rem = 0.;
                    terminal.scroll_to(0);
                    let _ = terminal.write(&bytes);
                }
            }
            cx.stop_propagation();
            return;
        }

        // The component input owns printing keys, backspace and word deletion; its
        // Change subscriber keeps `search` in step. Escape and Enter keep their search
        // meanings here for the case where focus is on the root rather than the field.
        if self.search.active {
            match key {
                "escape" => {
                    self.close_search(window, cx);
                    cx.stop_propagation();
                    return;
                }
                "enter" => {
                    // `InputEvent::PressEnter` already cycled the matches.
                    cx.stop_propagation();
                    return;
                }
                _ => {}
            }
        }

        // ⌘, toggles settings from anywhere the root still owns the keyboard.
        if modifiers.platform && !modifiers.control && !modifiers.alt && key == "," {
            self.toggle_settings(window, cx);
            cx.stop_propagation();
            return;
        }

        // The branch filter owns the keyboard while it is focused: its keystrokes
        // are filter text, never root history shortcuts (b/l/o would otherwise
        // close the picker or toggle presentation). Leaving the event unhandled
        // lets the focused input receive it.
        if self
            .branch_filter_input
            .read(cx)
            .focus_handle(cx)
            .is_focused(window)
        {
            return;
        }

        let Some(action) = intent(&modifiers, key, self.search.active) else {
            return;
        };
        match action {
            Intent::Search => self.focus_search(window, cx),
            Intent::Escape => {
                if self.agent_composer.is_some() {
                    self.close_agent_composer(window, cx);
                } else if self.diff_text_viewer.is_some() {
                    self.close_text_diff(cx);
                } else if self.conflict_view.open && self.conflict_view.selected.is_some() {
                    self.close_conflict_workspace(cx);
                } else if self.settings_open {
                    self.settings_open = false;
                    self.clear_settings_command_state();
                    if window.has_active_dialog(cx) {
                        window.close_dialog(cx);
                    }
                } else if self.filters_open {
                    self.filters_open = false;
                } else if self.search.active {
                    self.search.clear();
                } else if self.actions_open {
                    self.actions_open = false;
                } else {
                    self.clear_selection(cx);
                }
                cx.notify();
            }
            Intent::Next | Intent::Prev => {
                let forward = action == Intent::Next;
                let order = self.visible_order();
                let next = next_in_order(&order, self.selected.as_deref(), forward);
                if let Some(id) = next {
                    self.select(id, cx);
                }
            }
            Intent::Enter => {
                if self.search.active {
                    // Handled by `InputEvent::PressEnter` from the focused field.
                } else if let Some(id) = self.selected.clone() {
                    self.centre_on(&id, window, cx);
                }
            }
            Intent::Fit => {
                let fitted = self.layout.as_ref().map(|layout| {
                    Viewport::fit(
                        &layout.bounds,
                        Self::pane_size(self, window, cx),
                        &layout.zoom_to_fit,
                    )
                });
                if let Some(viewport) = fitted {
                    self.viewport = viewport;
                    cx.notify();
                }
            }
            Intent::Reload => self.reload(cx),
            Intent::Validate => self.start_actions(vec![Action::Validate], cx),
            Intent::Copy => {
                if let Some(id) = self.selected.clone() {
                    self.copy_id(&id, cx);
                }
            }
            Intent::Quit => cx.quit(),
            Intent::ToggleDiff => self.toggle_diff(cx),
            Intent::ToggleConflicts => self.toggle_conflicts(cx),
            Intent::PreviousChange => self.history_previous_change(cx),
            Intent::NextChange => self.history_next_change(cx),
            Intent::BranchPicker => self.toggle_history_branch_picker(window, cx),
            Intent::ToggleLayer => self.toggle_history_layers(cx),
            Intent::ToggleOrigin => self.toggle_history_origins(cx),
        }
        cx.stop_propagation();
    }
}

impl Render for AppView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.render_count += 1;
        self.ensure_history_listing(cx);
        if self.watch_task.is_none() {
            self.start_watch(cx);
        }
        if self.search_sub.is_none() {
            self.search_sub = Some(cx.subscribe(&self.search_input, Self::on_search_input));
        }
        if self.branch_filter_sub.is_none() {
            self.branch_filter_sub = Some(
                cx.subscribe(&self.branch_filter_input, Self::on_branch_filter_input),
            );
        }
        let (feedback, feedback_color) = if self.agent_is_running() {
            if let Some(notice) = &self.notice {
                (notice.clone(), *theme::DANGER)
            } else {
                ("running agent".to_string(), *theme::WARN)
            }
        } else if let Some(toast) = &self.toast {
            (toast.clone(), *theme::ACCENT)
        } else if let Some(label) = &self.running {
            (format!("running {label}"), *theme::WARN)
        } else if self.diff.as_ref().is_some_and(|diff| diff.running) {
            ("computing diff".to_string(), *theme::WARN)
        } else if self.deccy_bin.is_none() {
            (
                "deccy binary not found; set DECCY_BIN".to_string(),
                *theme::DANGER,
            )
        } else if let Some(notice) = &self.notice {
            (notice.clone(), *theme::DANGER)
        } else if let Some(error) = &self.error {
            (error.clone(), *theme::DANGER)
        } else {
            (String::new(), *theme::MUTED)
        };

        // The rail panel follows the selection. A flip back to visible must
        // re-drive the panes state (the same deferred resize the drawer sync
        // below uses): while hidden the centre measured the full width, and
        // the group's own sync only restores the rail slot, leaving the
        // centre's stale basis in `sizes` for `pane_size`/fit to read. Hold a
        // pending fit for one frame so it lands on the settled sizes.
        //
        // In diff mode gpui-base 1.0's reveal sync does not restore either
        // slot: the revealed rail lands at a proportional share (below its
        // minimum, then clamped by flex) and the left pane keeps a stretched
        // share, which the steady-state capture below would memorise. So
        // when diff is on, re-drive both widths, in two stages a painted
        // frame apart: this block captures both targets (before the capture
        // can overwrite them), its defer sizes the rail, and
        // `left_resize_after_rail` makes the next render size the left pane
        // from the bounds painted from the rail resize. Two calls in one
        // deferred block cannot work: `resize_panel_at_handle` rebuilds
        // its size vector from the last painted bounds on every call, so a
        // second call would clobber the first back to them. Each stage
        // transfers its delta to the centre first, so the centre settles
        // on the remainder and neither side pane moves.
        // Stage 2 of the diff rail-open resize (see the flag set in the
        // rail-flip block below):
        // this render is the first painted from the rail's deferred resize,
        // so a defer scheduled now reads those bounds, not the reveal
        // frame's. Consumed exactly once; it disarms itself if the rail or
        // diff mode went away in between.
        if let Some(left_target) = self.left_resize_after_rail.take() {
            let this = cx.entity();
            window.defer(cx, move |window, cx| {
                let _ = this.update(cx, |view, cx| {
                    if view.selected.is_none()
                        || (view.diff.is_none() && !view.conflict_view.open)
                    {
                        return;
                    }
                    view.panes.update(cx, |state, cx| {
                        state.resize_panel(0, px(left_target), window, cx);
                    });
                    cx.notify();
                });
            });
        }

        let rail_on = self.selected.is_some();
        if rail_on != self.rail_shown {
            self.rail_shown = rail_on;
            if rail_on {
                if self.fit_pending {
                    self.fit_hold = true;
                }
                let rail_panel_ix = if self.diff.is_some() || self.conflict_view.open {
                    2
                } else {
                    1
                };
                let target = self.rail_restore_size.max(120.);
                let diff_on = self.diff.is_some() || self.conflict_view.open;
                let left_target = self.left_restore_size.max(120.);
                if diff_on {
                    // gpui-base 1.0's reveal sync no longer restores the rail
                    // slot (it lands at a proportional share below its
                    // minimum), and `resize_panel_at_handle` rebuilds its
                    // size vector from the last painted bounds on every call,
                    // so in diff mode the rail and the left pane each need
                    // their own painted frame: this defer sizes the rail,
                    // and the flag below makes the next render stage the
                    // left pane's resize on the frame painted from it. The
                    // centre absorbs both deltas.
                    self.left_resize_after_rail = Some(left_target);
                }
                let this = cx.entity();
                window.defer(cx, move |window, cx| {
                    let _ = this.update(cx, |view, cx| {
                        if view.selected.is_none() {
                            return;
                        }
                        if diff_on && view.diff.is_none() && !view.conflict_view.open {
                            return;
                        }
                        view.panes.update(cx, |state, cx| {
                            state.resize_panel(rail_panel_ix, px(target), window, cx);
                        });
                        cx.notify();
                    });
                });
            }
        }


        // Stage C: the graph paints in the underlay, always (even while the
        // editor / text-diff viewer occupy the centre overlay slot); only
        // when there is no model does the underlay show the empty pane.
        let graph_underlay = if self.model.is_some() {
            graph_pane::render_pane(self, window, cx)
        } else {
            let mut pane = div()
                .flex_1()
                .id("empty-pane")
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .gap_1()
                .p_4();
            if let Some(error) = &self.error {
                pane = pane.child(
                    div()
                        .font_family("Menlo")
                        .text_size(px(theme::TEXT_BASE))
                        .text_color(*theme::DANGER)
                        .whitespace_normal()
                        .child(error.clone()),
                );
            }
            pane = pane.child(
                div()
                    .font_family("Menlo")
                    .text_size(px(theme::TEXT_MONO))
                    .text_color(*theme::MUTED)
                    .child("run `deccy init` in this directory to create a store"),
            );
            pane.into_any_element()
        };

        // Centre overlay slot: editor > text-diff viewer > transparent spacer
        // (the spacer inserts no hitbox, so graph clicks pass through it).
        let centre_overlay = if self.editor.is_some() {
            div()
                .flex()
                .w_full()
                .h_full()
                .occlude()
                .child(panels::render_editor(self, window, cx))
                .into_any_element()
        } else if self.diff_text_viewer.is_some() {
            div()
                .flex()
                .w_full()
                .h_full()
                .occlude()
                .child(panels::render_text_diff_pane(self, cx))
                .into_any_element()
        } else if self.conflict_view.open {
            div()
                .flex()
                .w_full()
                .h_full()
                .child(crate::conflict_view::render_conflict_workspace(self, cx))
                .into_any_element()
        } else {
            div().size_full().into_any_element()
        };

        // A visibility flip must re-measure the shell. `sync_panel_visibility` restores
        // the drawer's preferred size into `sizes`, but `update_panel_size` only replaces
        // a slot still holding `PANEL_MIN_SIZE`; the centre therefore keeps its closed
        // flex basis and both bases sum past the container. Programmatically resize the
        // drawer through the group's own state (the same path a drag uses) once the
        // newly visible panel has been measured. This is deliberately driven from the
        // render/toggle path, not from prepaint: prepaint must only report bounds, never
        // write state that the frame is currently laying out.
        if self.drawer_open != self.shell_drawer_shown {
            self.shell_drawer_shown = self.drawer_open;
            if self.drawer_open {
                let target = self.drawer_restore_size.max(120.);
                let this = cx.entity();
                window.defer(cx, move |window, cx| {
                    let _ = this.update(cx, |view, cx| {
                        // A second toggle may have arrived before this frame settled.
                        if !view.drawer_open {
                            return;
                        }
                        view.shell.update(cx, |state, cx| {
                            state.resize_panel(1, px(target), window, cx);
                        });
                        // Resizing keeps the graph where the user left it: only an explicit
                        // fit (`f`), a load or a layout change may move the viewport.
                        cx.notify();
                    });
                });
            } else {
                // The drawer is still visible in the state until this frame's group
                // render syncs it; collapse it now so the centre takes the whole shell.
                if let Some(size) = self.shell.read(cx).sizes().get(1).copied() {
                    if size > px(0.) {
                        self.drawer_restore_size = size.into();
                    }
                }
                self.shell.update(cx, |state, cx| {
                    state.resize_panel(1, px(0.), window, cx);
                });
            }
        } else if self.drawer_open {
            if let Some(size) = self.shell.read(cx).sizes().get(1).copied() {
                if size > px(0.) {
                    self.drawer_restore_size = size.into();
                }
            }
        }

        // The diff left panel mounts and unmounts with diff mode, shifting every later
        // slot — and the group reuses panel state by index, so a bare mount/unmount would
        // hand the centre the left panel's old size and the rail the centre's. Remember all
        // three widths across a flip and restore them, through the group's own state and
        // deferred (the same path a drag uses), once the newly mounted panel has measured.
        // A held fit is re-armed there so it lands on a settled frame, not a cascade frame
        // from the resize itself.
        // Compare and conflicts own the resizable left slot; the persistent
        // history panel otherwise paints over the left edge as an overlay, so
        // mounting it at startup never shifts the pane-group geometry.
        let left_on = self.diff.is_some() || self.conflict_view.open;
        if left_on != self.panes_left_shown {
            self.panes_left_shown = left_on;
            let sizes_now: Vec<f32> = self
                .panes
                .read(cx)
                .sizes()
                .iter()
                .map(|size| f32::from(*size))
                .collect();
            if left_on {
                if sizes_now.len() >= 2 {
                    if sizes_now[0] > 0. {
                        self.centre_restore_size = sizes_now[0];
                    }
                    if sizes_now[1] > 0. {
                        self.rail_restore_size = sizes_now[1];
                    }
                }
                let targets = [self.left_restore_size.max(120.)];
                let this = cx.entity();
                window.defer(cx, move |window, cx| {
                    let _ = this.update(cx, |view, cx| {
                        if view.diff.is_none() && !view.conflict_view.open {
                            return;
                        }
                        if view.fit_pending {
                            view.fit_hold = true;
                        }
                        view.panes.update(cx, |state, cx| {
                            for (ix, target) in targets.iter().enumerate() {
                                if *target > 0. {
                                    state.resize_panel(ix, px(*target), window, cx);
                                }
                            }
                        });
                        cx.notify();
                    });
                });
            } else {
                if sizes_now.len() >= 3 {
                    if sizes_now[0] > 0. {
                        self.left_restore_size = sizes_now[0];
                    }
                    if sizes_now[1] > 0. {
                        self.centre_restore_size = sizes_now[1];
                    }
                    if sizes_now[2] > 0. {
                        self.rail_restore_size = sizes_now[2];
                    }
                }
                let targets = [(1usize, self.rail_restore_size)];
                let this = cx.entity();
                window.defer(cx, move |window, cx| {
                    let _ = this.update(cx, |view, cx| {
                        if view.diff.is_some() || view.conflict_view.open {
                            return;
                        }
                        if view.fit_pending {
                            view.fit_hold = true;
                        }
                        view.panes.update(cx, |state, cx| {
                            for (ix, target) in targets.iter() {
                                if *target > 0. {
                                    state.resize_panel(*ix, px(*target), window, cx);
                                }
                            }
                        });
                        cx.notify();
                    });
                });
            }
        } else {
            let sizes_now: Vec<f32> = self
                .panes
                .read(cx)
                .sizes()
                .iter()
                .map(|size| f32::from(*size))
                .collect();
            if left_on {
                if sizes_now.len() >= 3 {
                    if sizes_now[0] > 0. {
                        self.left_restore_size = sizes_now[0];
                    }
                    if sizes_now[1] > 0. {
                        self.centre_restore_size = sizes_now[1];
                    }
                    if sizes_now[2] > 0. {
                        self.rail_restore_size = sizes_now[2];
                    }
                }
            } else if sizes_now.len() >= 2 {
                if sizes_now[0] > 0. {
                    self.centre_restore_size = sizes_now[0];
                }
                if sizes_now[1] > 0. {
                    self.rail_restore_size = sizes_now[1];
                }
            }
        }

        let viewport = window.viewport_size();
        let rail_ix = if left_on { 2 } else { 1 };
        let rail_w = self
            .panes
            .read(cx)
            .sizes()
            .get(rail_ix)
            .copied()
            .map(f32::from)
            .unwrap_or(theme::RIGHT_W);
        // Small-window policy: in each axis the flexible pane yields first. The rail
        // keeps MIN_RAIL_W while it fits, but below MIN_GRAPH_W + MIN_RAIL_W the graph
        // shrinks toward zero before the rail does; likewise a short window shrinks
        // the centre before taking the drawer below its 120px floor. Minimums are
        // clamped to the available space and maximums are clamped up to their minimum
        // so the group can never overflow its container or declare min > max.
        let width = f32::from(viewport.width);
        let shell_h = (f32::from(viewport.height) - theme::TOOLBAR_H - theme::STATUS_H).max(0.);
        let left_min = if left_on {
            available_min(180., width)
        } else {
            0.
        };
        let rail_min = available_min(theme::MIN_RAIL_W, width);
        let graph_min = available_min(theme::MIN_GRAPH_W, width - rail_min - left_min);
        let max_rail = (width - graph_min - left_min).max(rail_min);
        let max_graph = (width - rail_min - left_min).max(graph_min);
        let max_left = (width - graph_min - rail_min).max(left_min);
        let drawer_min = available_min(120., shell_h);
        let center_min = available_min(theme::MIN_CENTER_H, shell_h - drawer_min);
        let max_drawer = ((f32::from(viewport.height) * 0.6).max(120.))
            .min(shell_h)
            .max(drawer_min);
        // With the drawer hidden the centre owns the whole shell; once it is shown the
        // drawer's floor comes out of the centre's ceiling.
        let max_center = if self.drawer_open {
            shell_h - drawer_min
        } else {
            shell_h
        }
        .max(center_min);
        if self.editor_focus && self.editor.is_none() {
            window.focus(&self.focus, cx);
            self.editor_focus = false;
        }
        let left_pane = if self.conflict_view.open {
            div()
                .flex()
                .w_full()
                .h_full()
                .child(crate::conflict_view::render_conflict_list(self, cx))
                .into_any_element()
        } else if self.diff.is_some() {
            div()
                .flex()
                .w_full()
                .h_full()
                .occlude()
                .child(crate::diff_view::render_diff_left_pane(self, cx))
                .into_any_element()
        } else {
            div().into_any_element()
        };
        // The persistent history panel: in the left slot while Compare or
        // conflicts are closed, without joining the resizable pane group.
        let history_overlay = if left_on {
            None
        } else {
            Some(
                div()
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .left_0()
                    .w(px(theme::LEFT_W))
                    .child(crate::history_view::render_history_panel(self, cx)),
            )
        };

        div()
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .bg(*theme::BACKGROUND)
            .text_color(*theme::TEXT)
            .track_focus(&self.focus)
            .on_mouse_down(MouseButton::Left, cx.listener(|view, _, window, cx| {
                // A press on a history row must not dismiss its pin before the row's
                // click toggles it; any other press dismisses the pinned tooltip. The
                // row sets the flag on press, so consume it here when the event reaches
                // the root: a stale flag can never wedge the pin.
                let pressed_row = std::mem::take(&mut view.history_row_press);
                if !pressed_row && view.history_pin.is_some() {
                    view.history_pin = None;
                    cx.notify();
                }
                // Toolbar/rail/footer presses stop any card drag whose release missed the pane.
                view.card_drag = None;
                view.marquee = None;
                if view.terminal_focused {
                    view.terminal_focused = false;
                    cx.notify();
                }
                if view.filters_open {
                    view.filters_open = false;
                    cx.notify();
                }
                if view.actions_open {
                    view.actions_open = false;
                    cx.notify();
                }
                if view.search.active {
                    view.search.active = false;
                    view.blur_search(window, cx);
                    cx.notify();
                }
            }))
            .on_mouse_up_out(MouseButton::Left, cx.listener(|view, _, _, _| {
                // A release outside the pressed element still ends the press: drop the
                // history-row flag so a later press elsewhere can dismiss a pinned tooltip.
                view.history_row_press = false;
                view.marquee = None;
            }))
            .on_mouse_up(MouseButton::Left, cx.listener(|view, _, _, cx| {
                // The graph surface consumes its own mouse-up and finishes the marquee
                // first; a release elsewhere that still bubbles to the root (e.g. over the
                // toolbar) cancels the active marquee instead of leaving it stale.
                if view.marquee.take().is_some() {
                    cx.notify();
                }
            }))
            .on_key_down(cx.listener(Self::on_key))
            .on_action(cx.listener(|view: &mut AppView, _: &Quit, _window, cx| view.request_quit(cx)))
            .on_action(cx.listener(|view: &mut AppView, _: &SaveEditor, _window, cx| view.save_editor(cx)))
            .on_action(cx.listener(|view: &mut AppView, _: &CloseEditor, window, cx| {
                // The Input context binds Escape to CloseEditor. With no editor open that
                // action is the input's Escape path, so close search instead of swallowing it.
                if view.editor.is_some() {
                    view.request_close_editor(cx);
                } else if view.search.active {
                    view.close_search(window, cx);
                    cx.stop_propagation();
                }
            }))
            .on_action(cx.listener(|view: &mut AppView, _: &ToggleWrap, window, cx| {
                if view.editor.is_some() {
                    view.toggle_editor_wrap(window, cx);
                } else if view.diff_text_viewer.is_some() {
                    view.toggle_diff_text_wrap(cx);
                }
            }))
            .child(panels::render_toolbar(self, cx))
            .child(
                // Stage C: a relative flex_1 wrapper; the graph underlay paints
                // first (absolute, inset_0) and the panels overlay second
                // (absolute, inset_0, no background of its own) on top of it.
                // The group paints `size_full`; give it the free space between
                // the toolbar and status bar instead of the whole window height.
                div()
                    .flex_1()
                    .min_h(px(0.))
                    .relative()
                    .child(
                        div()
                            .id("graph-underlay")
                            .absolute()
                            .inset_0()
                            .child(graph_underlay),
                    )
                    .child(
                        div()
                            .id("panels-overlay")
                            .absolute()
                            .inset_0()
                            .on_mouse_down(MouseButton::Left, cx.listener(|view, _, _, cx| {
                                // Any press in the panels dismisses a pinned history
                                // tooltip, except the row press whose click toggles it.
                                if !view.history_row_press && view.history_pin.is_some() {
                                    view.history_pin = None;
                                    cx.notify();
                                }
                            }))
                            .child(
                                v_resizable("shell")
                                .with_state(&self.shell)
                                .child(
                                    resizable_panel()
                                        .size_range(
                                            px(available_min(
                                                theme::MIN_CENTER_H,
                                                shell_h - available_min(120., shell_h),
                                            ))..px(max_center),
                                        )
                                        .child(
                                            h_resizable("panes")
                                                .with_state(&self.panes)
                                                .when(left_on, |panes| {
                                                    panes.child(
                                                        resizable_panel()
                                                            .size(px(theme::LEFT_W))
                                                            .size_range(px(left_min)..px(max_left))
                                                            .flex_grow_0()
                                                            .visible(left_on)
                                                            .child(left_pane),
                                                    )
                                                })
                                                .child(
                                                    resizable_panel()
                                                        .size_range(px(graph_min)..px(max_graph))
                                                        .child(centre_overlay),
                                                )
                                                .child(
                                                    resizable_panel()
                                                        .size(px(theme::RIGHT_W))
                                                        .size_range(
                                                            px(available_min(theme::MIN_RAIL_W, width))..px(max_rail),
                                                        )
                                                        .flex_none()
                                                        .visible(self.selected.is_some())
                                                        .child(
                                                            div()
                                                                .flex()
                                                                .w_full()
                                                                .h_full()
                                                                .occlude()
                                                                .child(panels::render_right_rail(
                                                                    self, rail_w, window, cx,
                                                                )),
                                                        ),
                                                ),
                                        ),
                                )
                                .child({
                                    let drawer = if self.drawer_open {
                                        div()
                                            .flex()
                                            .w_full()
                                            .h_full()
                                            .occlude()
                                            .child(panels::render_drawer(self, window, cx))
                                            .into_any_element()
                                    } else {
                                        div().into_any_element()
                                    };
                                    let view = &*self;
                                    resizable_panel()
                                        .size(px(theme::DRAWER_H))
                                        .size_range(
                                            px(available_min(120., shell_h))..px(max_drawer),
                                        )
                                        .visible(view.drawer_open)
                                        .child(drawer)
                                }),
                            ),
                    )
            )
            .children(history_overlay)
            .child(
                div()
                    .h(px(theme::STATUS_H))
                    .flex_none()
                    .flex()
                    .items_center()
                    .border_t_1()
                    .border_color(*theme::BORDER)
                    .px_3()
                    .gap_3()
                    .child(crate::history_view::render_history_strip(self))
                    .child(
                        Button::new("drawer-toggle")
                            .label(if self.drawer_open {
                                "▾ close drawer"
                            } else {
                                "▴ open drawer"
                            })
                            .tooltip("Toggle the terminal drawer")
                            .ghost()
                            .small()
                            .flex_none()
                            .font_family("Menlo")
                            .text_size(px(theme::TEXT_MONO))
                            .text_color(if self.drawer_open {
                                *theme::ACCENT
                            } else {
                                *theme::MUTED
                            })
                            .on_click(cx.listener(|view, _, window, cx| {
                                view.drawer_open = !view.drawer_open;
                                if view.drawer_open {
                                    if view.drawer_tab == DrawerTab::Terminal {
                                        view.terminal_focused = true;
                                        window.focus(&view.focus, cx);
                                    }
                                } else {
                                    view.terminal_focused = false;
                                    view.focus_keys(window, cx);
                                }
                                cx.notify();
                            })),
                    )
                    .child(
                        div()
                            .flex_1()
                            .flex()
                            .justify_end()
                            .font_family("Menlo")
                            .text_size(px(theme::TEXT_MONO))
                            .text_color(feedback_color)
                            .child(
                                Label::new(feedback)
                                    .font_family("Menlo")
                                    .text_size(px(theme::TEXT_MONO))
                                    .text_color(feedback_color)
                                    .line_clamp(1),
                            ),
                    ),
            )
    }
}

/// Step-6 key meanings, decided before any gpui handler runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Intent {
    Search,
    Escape,
    Next,
    Prev,
    Fit,
    Reload,
    Validate,
    Copy,
    Quit,
    Enter,
    ToggleDiff,
    ToggleConflicts,
    PreviousChange,
    NextChange,
    BranchPicker,
    ToggleLayer,
    ToggleOrigin,
}

/// The step-6 keymap (PLAN §1 + §9). `platform` is ⌘ on macOS.
pub fn intent(modifiers: &gpui::Modifiers, key: &str, search_active: bool) -> Option<Intent> {
    if modifiers.control || modifiers.alt {
        return None;
    }
    if modifiers.platform {
        return match key {
            "c" => Some(Intent::Copy),
            "q" => Some(Intent::Quit),
            _ => None,
        };
    }
    // Shift is typing, not a shortcut: shift-[ is "{", shift-b is "B", and so
    // on. Plain keys stay unaffected.
    if modifiers.shift {
        return None;
    }
    if search_active {
        return match key {
            "escape" => Some(Intent::Escape),
            "enter" => Some(Intent::Enter),
            _ => None,
        };
    }
    match key {
        "/" => Some(Intent::Search),
        "escape" => Some(Intent::Escape),
        "j" | "down" => Some(Intent::Next),
        "k" | "up" => Some(Intent::Prev),
        "enter" => Some(Intent::Enter),
        "f" => Some(Intent::Fit),
        "r" => Some(Intent::Reload),
        "v" => Some(Intent::Validate),
        "d" => Some(Intent::ToggleDiff),
        "c" => Some(Intent::ToggleConflicts),
        "[" => Some(Intent::PreviousChange),
        "]" => Some(Intent::NextChange),
        "b" => Some(Intent::BranchPicker),
        "l" => Some(Intent::ToggleLayer),
        "o" => Some(Intent::ToggleOrigin),
        _ => None,
    }
}

/// Selection movement in left-rail order, wrapping at the ends; `None` starts at the first
/// (forward) or last (backward) entry; empty order -> None.
pub fn next_in_order(order: &[String], selected: Option<&str>, forward: bool) -> Option<String> {
    if order.is_empty() {
        return None;
    }
    let Some(index) = selected.and_then(|id| order.iter().position(|item| item == id)) else {
        return order.get(if forward { 0 } else { order.len() - 1 }).cloned();
    };
    let next = if forward {
        (index + 1) % order.len()
    } else {
        (index + order.len() - 1) % order.len()
    };
    order.get(next).cloned()
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};

    // A targeted import: `use super::*` would also import gpui's `test` attribute macro,
    // shadowing the built-in `#[test]` in this binary crate.
    use super::{Level, Model};
    use crate::theme;

    /// Production source only: cut at the test module and drop `//` comments so guards
    /// assert code tokens rather than prose.
    fn production_source(name: &str) -> String {
        let source = fs::read_to_string(format!("{}/src/{name}", env!("CARGO_MANIFEST_DIR")))
            .unwrap_or_else(|error| panic!("read src/{name}: {error}"));
        let cut = source
            .find("\n#[cfg(test)]\nmod tests {")
            .unwrap_or_else(|| panic!("src/{name} must have a test-module marker"));
        source[..cut]
            .lines()
            .map(|line| line.split("//").next().unwrap_or(""))
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn function_source<'a>(source: &'a str, signature: &str) -> &'a str {
        let start = source
            .find(signature)
            .unwrap_or_else(|| panic!("missing {signature}"));
        let rest = &source[start..];
        let end = [
            "\nfn ",
            "\npub fn ",
            "\npub(crate) fn ",
            "\n    fn ",
            "\n    pub fn ",
            "\n    pub(crate) fn ",
        ]
        .iter()
        .filter_map(|marker| rest.find(marker))
        .min()
        .unwrap_or(rest.len());
        &rest[..end]
    }

    fn call_source<'a>(source: &'a str, start: usize) -> &'a str {
        let mut depth = 0i32;
        for (offset, ch) in source[start..].char_indices() {
            match ch {
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth == 0 {
                        return &source[start..start + offset + 1];
                    }
                }
                _ => {}
            }
        }
        &source[start..]
    }

    /// The full `{ .. }` body of a function/struct/if, not a byte window.
    fn brace_block<'a>(source: &'a str, signature: &str) -> &'a str {
        let start = source
            .find(signature)
            .unwrap_or_else(|| panic!("missing {signature}"));
        let open = start
            + source[start..]
                .find('{')
                .unwrap_or_else(|| panic!("no block for {signature}"));
        let mut depth = 0i32;
        for (offset, ch) in source[open..].char_indices() {
            match ch {
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        return &source[open..open + offset + 1];
                    }
                }
                _ => {}
            }
        }
        panic!("unbalanced block for {signature}");
    }

    /// The `.child(..)` expression that mounts `needle`.
    fn child_call_containing<'a>(source: &'a str, needle: &str) -> &'a str {
        let at = source
            .find(needle)
            .unwrap_or_else(|| panic!("missing {needle}"));
        let child = source[..at]
            .rfind(".child(")
            .unwrap_or_else(|| panic!("{needle} is not mounted by .child(..)"));
        call_source(source, child + ".child".len())
    }

    /// Each `resizable_panel()` builder chain, up to the next panel builder.
    fn panel_segments<'a>(source: &'a str) -> Vec<&'a str> {
        let starts: Vec<usize> = source
            .match_indices("resizable_panel()")
            .map(|(index, _)| index)
            .collect();
        starts
            .iter()
            .enumerate()
            .map(|(index, &start)| {
                let end = starts.get(index + 1).copied().unwrap_or(source.len());
                &source[start..end]
            })
            .collect()
    }

    #[test]
    fn view_hands_discovery_no_manifest_dir() {
        let source = production_source("view.rs");
        let call_at = source
            .find("actions::discover_binary(")
            .expect("discover_binary call in AppView::new");
        let call = call_source(&source, call_at);

        let open = call.find('(').expect("open paren in call");
        let close = call.rfind(')').expect("close paren in call");
        let args = call[open + 1..close]
            .split(',')
            .filter(|arg| !arg.trim().is_empty())
            .collect::<Vec<_>>();
        assert_eq!(args.len(), 3, "discovery takes exactly three args: {call}");
        assert!(
            !call.contains("CARGO_MANIFEST_DIR"),
            "the view must not pass a manifest dir: {call}"
        );
        for arg in ["deccy_bin_flag", "env_value", "path_dirs.into_iter()"] {
            assert!(call.contains(arg), "missing {arg} in {call}");
        }
    }

    static NEXT_STORE: AtomicUsize = AtomicUsize::new(0);

    struct Store {
        root: PathBuf,
    }

    impl Store {
        fn new() -> Store {
            let root = std::env::temp_dir().join(format!(
                "deccy-gui-view-{}-{}",
                std::process::id(),
                NEXT_STORE.fetch_add(1, Ordering::Relaxed)
            ));
            let _ = fs::remove_dir_all(&root);
            fs::create_dir_all(root.join(".deccy/nodes")).expect("create nodes dir");
            Store { root }
        }
    }

    impl Drop for Store {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    #[test]
    fn debug_problems_count_excludes_work_items() {
        let store = Store::new();
        let decision = "z".repeat(32);
        let connector = "y".repeat(32);
        let recorded = deccy::canonical::blob_digest(b"alpha\n");
        fs::write(store.root.join("alpha.md"), b"alpha\n").expect("write claim");
        fs::write(
            store.root.join(".deccy/nodes").join(format!("{decision}.json")),
            format!(
                "{{\"claims\":{{\"alpha.md\":\"{recorded}\"}},\"id\":\"{decision}\",\"kind\":\"decision\",\"rationale\":null,\"title\":\"A\",\"type\":\"text\"}}\n"
            ),
        )
        .expect("write decision");
        fs::write(
            store.root.join(".deccy/nodes").join(format!("{connector}.json")),
            format!(
                "{{\"claims\":{{}},\"id\":\"{connector}\",\"kind\":\"connector\",\"rationale\":null,\"title\":\"C\",\"type\":\"non-contradiction\",\"head\":[{{\"at\":\"current\",\"id\":\"{decision}\"}}],\"tail\":[]}}\n"
            ),
        )
        .expect("write connector");
        fs::write(store.root.join("alpha.md"), b"alpha\nedited\n").expect("drift claim");

        let model = Model::load(&store.root).expect("load fixture");
        let problems = model
            .findings
            .iter()
            .filter(|finding| finding.level == Level::Problem)
            .count();
        assert_eq!(problems, 1, "fixture should have one validate problem: {:#?}", model.findings);
        assert!(model.findings.len() > problems, "fixture should include work items");
        assert_eq!(
            problems, 1,
            "validate problem count must exclude work items among {} findings",
            model.findings.len()
        );
    }

    /// Source guard: the status bar is a thin feedback line, not a summary rail.
    #[test]
    fn render_drops_left_rail_status_counts_and_vcs() {
        let source = fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/view.rs"))
            .expect("read view source");
        let render = source
            .split("fn render(")
            .nth(1)
            .expect("render function")
            .split("fn intent")
            .next()
            .expect("end of render");
        for (forbidden, why) in [
            ("render_left_rail", "render must not mount a left rail"),
            ("count_lines(", "render must not compute status summary counts"),
            (" nodes · ", "status bar must not show node/edge counts"),
            (" vcs ", "status bar must not show a vcs label"),
            ("·  vcs", "status bar must not append a vcs label"),
            ("vcs {vcs}", "status bar must not append a vcs label"),
        ] {
            assert!(
                !render.contains(forbidden),
                "render must not contain {forbidden:?}: {why}"
            );
        }
        assert!(
            render.contains("drawer-toggle"),
            "render must render an always-visible drawer toggle with id `drawer-toggle`"
        );
    }

    /// The toggle lives after the conditional drawer, so it exists before any action runs.
    #[test]
    fn drawer_toggle_is_always_rendered_and_flips_open() {
        let source = fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/view.rs"))
            .expect("read view source");
        let render = source
            .split("fn render(")
            .nth(1)
            .expect("render function")
            .split("fn intent")
            .next()
            .expect("end of render");
        let drawer = render
            .find("if self.drawer_open")
            .expect("conditional action drawer in render");
        let drawer_close = drawer
            + render[drawer..]
                .find("div().into_any_element()")
                .expect("end of the conditional drawer's else branch");
        let toggle = render
            .find("drawer-toggle")
            .expect("drawer-toggle element in render");
        assert!(
            drawer < toggle && drawer_close < toggle,
            "drawer-toggle must render after the `if self.drawer_open` drawer block \
             (closes at {drawer_close}); toggle found at {toggle}"
        );
        assert!(
            render[toggle..].contains("drawer_open = !"),
            "drawer-toggle handler must flip state with `drawer_open = !`"
        );
        assert!(
            render.contains("▴") && render.contains("▾"),
            "drawer-toggle must show ▴ when closed and ▾ when open"
        );
    }

    /// Source guard: the footer leads with the labelled drawer control and ends with feedback.
    #[test]
    fn footer_toggle_sits_left_with_open_close_label_and_feedback_on_the_right() {
        let source = fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/view.rs"))
            .expect("read view source");
        let render = source
            .split("fn render(")
            .nth(1)
            .expect("render function")
            .split("fn intent")
            .next()
            .expect("end of render");
        for needle in ["open drawer", "close drawer", "drawer-toggle"] {
            assert!(
                render.contains(needle),
                "render must contain {needle:?} in the footer drawer control"
            );
        }
        let toggle = render.find("open drawer").expect("open drawer label");
        let feedback = render
            .find("Label::new(feedback)")
            .expect("feedback line in the footer");
        assert!(
            toggle < feedback,
            "the `open drawer` control at {toggle} must precede the feedback Label at {feedback}"
        );
        assert!(
            render.contains("justify_end"),
            "the feedback line must be right-aligned with `justify_end`"
        );
    }

    /// A window-level mouse-down exits search everywhere (the search field stops propagation),
    /// but must not disturb the selection.
    #[test]
    fn root_mouse_down_deactivates_search() {
        let source = fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/view.rs"))
            .expect("read view source");
        let render = source
            .split("fn render(")
            .nth(1)
            .expect("render function")
            .split("fn intent")
            .next()
            .expect("end of render");
        let key_down = render.find(".on_key_down(").expect("root on_key_down");
        let before_key_down = &render[..key_down];
        let mouse_down = before_key_down
            .rfind(".on_mouse_down(")
            .expect("root on_mouse_down before on_key_down");
        let handler = &before_key_down[mouse_down..];
        assert!(
            handler.contains("search.active = false"),
            "root mouse-down must deactivate search: {handler:?}"
        );
        for forbidden in ["selected = None", "selected.take()"] {
            assert!(
                !handler.contains(forbidden),
                "root mouse-down must not clear the selection, but found {forbidden:?}: \
                 {handler:?}"
            );
        }
    }

    #[test]
    fn reload_reapplies_manual_positions_and_prunes_missing_nodes() {
        let source = fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/view.rs"))
            .expect("read view source");
        // view.rs has a test-only import before the test module; drop it as well so the
        // remaining prefix is the production source, cut at the test-module marker.
        let cut = source
            .find("\n#[cfg(test)]\nmod tests {")
            .expect("start of the view test module");
        let production = source[..cut].replace("#[cfg(test)]\nuse crate::model::Level;\n", "");

        let new = production
            .split("pub fn new(")
            .nth(1)
            .expect("AppView::new")
            .split("\n    /// ")
            .next()
            .expect("end of AppView::new");
        assert!(
            new.contains("layout_with("),
            "AppView::new must seed its initial layout through layout_with: {new:?}"
        );
        let apply = production
            .split("fn apply_load(")
            .nth(1)
            .expect("apply_load function")
            .split("\n    /// ")
            .next()
            .expect("end of apply_load");
        for needle in ["layout_with(", "positions.retain(", "contains_key"] {
            assert!(
                apply.contains(needle),
                "apply_load must contain {needle:?} to reapply and prune manual positions: \
                 {apply:?}"
            );
        }
        assert!(
            apply.contains("fit_pending"),
            "apply_load must keep its fit_pending handling: {apply:?}"
        );
        assert!(
            !apply.contains("layout::layout("),
            "apply_load must not bypass layout_with with the plain layout: {apply:?}"
        );
    }

    #[test]
    fn outside_release_cannot_leave_a_stale_card_drag() {
        let source = fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/view.rs"))
            .expect("read view source");
        let cut = source
            .find("\n#[cfg(test)]\nmod tests {")
            .expect("start of the view test module");
        let production = &source[..cut];
        let render = production
            .split("fn render(")
            .nth(1)
            .expect("AppView::render")
            .split("\n    /// ")
            .next()
            .expect("end of AppView::render");
        let anchor = render
            .find(".track_focus(&self.focus)")
            .expect("root focus anchor");
        let end = anchor
            + render[anchor..]
                .find(".child(panels::render_toolbar")
                .expect("toolbar child ends the root handler chain");
        let root = &render[anchor..end];
        let clears = root.contains("card_drag = None") || root.contains("card_drag.take(");
        assert!(
            clears
                && (root.contains(".on_mouse_down(")
                    || root.contains(".on_mouse_up(")
                    || root.contains(".capture_any_mouse_down(")
                    || root.contains(".capture_any_mouse_up(")),
            "a card released over the toolbar/right rail never reaches the pane's mouse-up \
             handler; the root mouse handler must drop card_drag so the next press cannot \
             resume the stale drag: {root:?}"
        );
    }

    /// Opening the menu must never survive a press outside it, including on the graph.
    #[test]
    fn filter_menu_closes_on_every_outside_press() {
        fn production_source(name: &str) -> String {
            let source = fs::read_to_string(format!(
                "{}/src/{name}",
                env!("CARGO_MANIFEST_DIR")
            ))
            .unwrap_or_else(|error| panic!("read src/{name}: {error}"));
            let cut = source
                .find("\n#[cfg(test)]\nmod tests {")
                .unwrap_or_else(|| panic!("src/{name} must have a test-module marker"));
            source[..cut]
                .lines()
                .map(|line| line.split("//").next().unwrap_or(""))
                .collect::<Vec<_>>()
                .join("\n")
        }

        fn function_source<'a>(source: &'a str, name: &str) -> &'a str {
            let start = source
                .find(name)
                .unwrap_or_else(|| panic!("missing function {name}"));
            let rest = &source[start..];
            let end = [
                "\nfn ",
                "\npub fn ",
                "\npub(crate) fn ",
                "\n    fn ",
                "\n    pub fn ",
                "\n    pub(crate) fn ",
            ]
            .iter()
            .filter_map(|marker| rest.find(marker))
            .min()
            .unwrap_or(rest.len());
            &rest[..end]
        }

        // One `on_mouse_down(..)` call, not the bytes up to the next handler: unrelated
        // press wiring added between the card and the surface must not reshape this gate.
        fn mouse_down_handler<'a>(source: &'a str, at: usize) -> &'a str {
            let open = at + ".on_mouse_down(".len() - 1;
            let mut depth = 0i32;
            let mut in_string = false;
            let mut escaped = false;
            for (offset, ch) in source[open..].char_indices() {
                if in_string {
                    if escaped {
                        escaped = false;
                    } else if ch == '\\' {
                        escaped = true;
                    } else if ch == '"' {
                        in_string = false;
                    }
                    continue;
                }
                match ch {
                    '"' => in_string = true,
                    '(' => depth += 1,
                    ')' => {
                        depth -= 1;
                        if depth == 0 {
                            return &source[at..open + offset + 1];
                        }
                    }
                    _ => {}
                }
            }
            panic!("unbalanced on_mouse_down call");
        }

        let view = production_source("view.rs");
        let render = function_source(&view, "fn render(");
        let key_down = render.find(".on_key_down(").expect("root on_key_down");
        let mouse_down = render[..key_down]
            .rfind(".on_mouse_down(")
            .expect("root on_mouse_down");
        let root = &render[mouse_down..key_down];
        assert!(
            root.contains("filters_open = false"),
            "the root mouse-down handler must close the filter menu: {root:?}"
        );
        assert!(
            root.contains("actions_open = false"),
            "the root mouse-down handler must also close the actions menu (Stage C): {root:?}"
        );

        let panels = production_source("panels.rs");
        let toolbar = function_source(&panels, "fn render_toolbar(");
        let field = toolbar.find("\"search-field\"").expect("search field id");
        let down = toolbar[field..]
            .find(".on_mouse_down(")
            .map(|index| field + index)
            .expect("search field on_mouse_down");
        let end = toolbar[down..]
            .find(".child(")
            .map(|index| down + index)
            .unwrap_or(toolbar.len());
        let search = &toolbar[down..end];
        assert!(
            search.contains("filters_open = false"),
            "pressing the search field must close the filter menu: {search:?}"
        );

        let graph = production_source("graph_pane.rs");
        let pane = function_source(&graph, "fn render_pane(");
        let card = pane.find(".on_mouse_down(").expect("card press handler");
        let card_handler = mouse_down_handler(&pane, card);
        assert!(
            card_handler.contains("filters_open = false"),
            "pressing a card must close the filter menu: {card_handler:?}"
        );
        let surface_at = pane.find(".id(\"graph-pane\")").expect("graph surface");
        let surface = &pane[surface_at..];
        let down = surface.find(".on_mouse_down(").expect("graph surface press handler");
        let surface_handler = mouse_down_handler(surface, down);
        assert!(
            surface_handler.contains("filters_open = false"),
            "pressing the graph surface must close the filter menu: {surface_handler:?}"
        );
    }

    /// Escape consumes the filter menu first; deselecting is the second press's job.
    #[test]
    fn escape_closes_the_filter_menu_before_deselecting() {
        fn production_source(name: &str) -> String {
            let source = fs::read_to_string(format!(
                "{}/src/{name}",
                env!("CARGO_MANIFEST_DIR")
            ))
            .unwrap_or_else(|error| panic!("read src/{name}: {error}"));
            let cut = source
                .find("\n#[cfg(test)]\nmod tests {")
                .unwrap_or_else(|| panic!("src/{name} must have a test-module marker"));
            source[..cut]
                .lines()
                .map(|line| line.split("//").next().unwrap_or(""))
                .collect::<Vec<_>>()
                .join("\n")
        }

        fn function_source<'a>(source: &'a str, name: &str) -> &'a str {
            let start = source
                .find(name)
                .unwrap_or_else(|| panic!("missing function {name}"));
            let rest = &source[start..];
            let end = [
                "\nfn ",
                "\npub fn ",
                "\npub(crate) fn ",
                "\n    fn ",
                "\n    pub fn ",
                "\n    pub(crate) fn ",
            ]
            .iter()
            .filter_map(|marker| rest.find(marker))
            .min()
            .unwrap_or(rest.len());
            &rest[..end]
        }

        let source = production_source("view.rs");
        let on_key = function_source(&source, "fn on_key(");
        let escape = on_key
            .find("Intent::Escape =>")
            .expect("Intent::Escape arm in on_key");
        let arm = &on_key[escape..];
        let mut depth = 0i32;
        let mut end = arm.len();
        for (index, ch) in arm.char_indices() {
            match ch {
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        end = index + ch.len_utf8();
                        break;
                    }
                }
                _ => {}
            }
        }
        let arm = &arm[..end];
        let close = arm
            .find("filters_open")
            .expect("the Escape arm must check the filter menu before deselecting");
        let deselect = arm
            .find("self.selected = None")
            .or_else(|| arm.find("self.selected.take()"))
            .or_else(|| arm.find("clear_selection("))
            .expect("the Escape arm must still deselect when no menu is open");
        let composer_close = arm
            .find("agent_composer")
            .expect("the Escape arm must close the Stage C2 agent composer first");
        assert!(
            composer_close < close && close < deselect,
            "`agent_composer` at {composer_close} must precede `filters_open` at {close}, which must precede `self.selected = None` at {deselect}: {arm:?}"
        );
        let actions_close = arm
            .find("actions_open")
            .expect("the Escape arm must also close the actions menu (Stage C)");
        assert!(
            actions_close < deselect,
            "`actions_open` at {actions_close} must precede `self.selected = None` at {deselect}: {arm:?}"
        );
    }

    #[test]
    fn the_pane_split_is_a_resizable_group_with_the_diff_left_pane() {
        let view = production_source("view.rs");
        let render = function_source(&view, "fn render(");
        let panes = child_call_containing(render, "h_resizable(\"panes\")");
        assert!(panes.contains(".with_state(&self.panes)"), "the panes group must be bound to its state entity: {panes:?}");
        // Stage B: the left area is the persistent history panel by default, and
        // Compare mounts its own comparison pane when it is explicitly open; the
        // centre panel follows it and the rail stays last at RIGHT_W.
        assert!(render.contains("theme::LEFT_W"), "the left panel's initial size is LEFT_W: {render:?}");
        assert!(render.contains("render_diff_left_pane"), "render must mount the Compare left pane: {render:?}");
        assert!(render.contains("theme::RIGHT_W"), "the rail starts at RIGHT_W");
        assert!(render.contains("theme::MIN_RAIL_W"), "the rail clamps at MIN_RAIL_W");
        assert!(render.contains("theme::MIN_GRAPH_W"), "the centre keeps MIN_GRAPH_W as its minimum");
        assert!(!render.contains("\"rail-splitter\""), "the hand-drawn splitter must be gone");
        // Stage C (graph underlay): inside the centre *overlay* slot the precedence
        // is editor > text-diff viewer > transparent spacer; the graph is no longer
        // a centre branch at all -- it paints in the underlay before the overlay.
        let centre_at = render.find("let centre_overlay").expect("centre_overlay local in render");
        let editor_at = render[centre_at..].find("self.editor.is_some()").map(|o| centre_at + o).expect("editor branch in centre_overlay");
        let viewer_at = render[centre_at..].find("diff_text_viewer").map(|o| centre_at + o).expect("text-diff viewer branch in centre_overlay");
        let spacer_at = render[centre_at..].find("div().size_full()").map(|o| centre_at + o).expect("transparent spacer branch in centre_overlay");
        assert!(centre_at < editor_at && editor_at < viewer_at && viewer_at < spacer_at, "centre_overlay precedence editor > text-diff viewer > spacer: centre@{centre_at} editor@{editor_at} viewer@{viewer_at} spacer@{spacer_at}");
        assert!(render.contains("render_text_diff_pane"), "the centre mounts the text-diff pane");
        let graph_at = render.find("render_pane(self").expect("graph underlay branch in render");
        let overlay_at = render.find("\"panels-overlay\"").expect("panels overlay wrapper in render");
        assert!(graph_at < overlay_at, "the graph underlay must be built before the panels overlay: graph@{graph_at} overlay@{overlay_at}");
        assert!(graph_at < centre_at || graph_at > spacer_at, "render_pane must not be a branch of centre_overlay (it lives in the underlay): graph@{graph_at} centre@{centre_at} spacer@{spacer_at}");
        let app_view = brace_block(&view, "pub struct AppView {");
        for field in ["panes: Entity<ResizableState>", "shell: Entity<ResizableState>", "diff_text_viewer: Option<String>"] {
            assert!(app_view.contains(field), "AppView must own {field:?}: {app_view:?}");
        }
        let new = brace_block(&view, "pub fn new(");
        assert!(new.matches("ResizableState").count() >= 2, "AppView::new must create both resizable state entities");
        assert!(new.contains("diff_text_viewer"), "AppView::new must initialise the text-diff viewer slot");
    }

    #[test]
    fn the_drawer_is_a_resizable_panel() {
        let view = production_source("view.rs");
        let render = function_source(&view, "fn render(");
        let shell = child_call_containing(render, "v_resizable(\"shell\")");
        assert!(
            shell.contains(".with_state(&self.shell)"),
            "the shell group must be bound to its state entity: {shell:?}"
        );
        assert!(
            shell.contains("h_resizable(\"panes\")"),
            "the shell must contain the horizontal panes group: {shell:?}"
        );
        assert_eq!(
            render.matches("render_drawer(").count(),
            1,
            "render must mount exactly one drawer, not a hidden shadow copy: {render:?}"
        );
        assert_eq!(
            render.matches(".visible(view.drawer_open)").count(),
            1,
            "only the single resizable drawer panel may follow drawer_open: {render:?}"
        );
        assert!(
            !render.contains(".id(\"drawer\")"),
            "the drawer element belongs to render_drawer, not a second branch of render"
        );
        assert!(
            shell.contains("render_drawer("),
            "the shell's drawer panel must still mount the drawer: {shell:?}"
        );
        let drawer = panel_segments(shell)
            .into_iter()
            .find(|panel| panel.contains(".visible(view.drawer_open)"))
            .expect("the drawer must be a resizable panel whose visibility follows drawer_open");
        // Exactly one `render_drawer(` in `render` plus the headless mount gate below
        // rules out a second `if self.drawer_open` mounting a shadow drawer.
        assert!(
            shell.contains("render_drawer("),
            "the shell's drawer panel must still mount the drawer: {shell:?}"
        );
        assert!(
            drawer.contains(".size_range(") && drawer.contains("theme::DRAWER_H"),
            "the drawer panel must clamp its initial DRAWER_H height: {drawer:?}"
        );
        assert!(
            !render.contains(".h(px(view.drawer_h))"),
            "the drawer must be sized by the group, not by a fixed element height"
        );

        let panels = production_source("panels.rs");
        let drawer_fn = function_source(&panels, "fn render_drawer(");
        assert!(
            !drawer_fn.contains("\"drawer-resize\"") && !drawer_fn.contains("drawer_drag"),
            "the drawer's hand-drawn resize strip must be gone: {drawer_fn:?}"
        );
    }

    #[test]
    fn the_shell_keeps_no_hand_rolled_split_state() {
        for file in ["view.rs", "panels.rs", "graph_pane.rs"] {
            let production = production_source(file);
            for needle in [
                "rail_drag", "drawer_drag", "rail_width(", "drawer_height(",
                "SPLIT_W", "\"rail-splitter\"", "\"drawer-resize\"",
            ] {
                assert!(
                    !production.contains(needle),
                    "src/{file} must not keep the hand-rolled splitter token {needle:?}"
                );
            }
        }
        let view = production_source("view.rs");
        let app_view = brace_block(&view, "pub struct AppView {");
        assert!(
            !app_view.contains("right_w") && !app_view.contains("drawer_h"),
            "AppView must not carry live split sizes: {app_view:?}"
        );
        let new = brace_block(&view, "pub fn new(");
        assert!(
            !new.contains("right_w:") && !new.contains("drawer_h:"),
            "AppView::new must not initialise live split sizes: {new:?}"
        );
    }

    #[test]
    fn pane_size_reads_the_measured_graph_pane() {
        // Stage C: pane_size describes the graph *underlay*, not the centre slot
        // of the panes overlay, so it reads the prepaint-measured
        // `graph_pane_bounds` and never the resizable groups' sizes.
        let view = production_source("view.rs");
        let pane_size = brace_block(&view, "fn pane_size(");
        assert!(
            pane_size.contains("graph_pane_bounds"),
            "pane_size must read the measured graph_pane_bounds: {pane_size:?}"
        );
        assert!(
            pane_size.contains("viewport_size()"),
            "pane_size must still use the viewport for the pre-measurement fallback: {pane_size:?}"
        );
        for needle in ["theme::TOOLBAR_H", "theme::STATUS_H"] {
            assert!(
                pane_size.contains(needle),
                "the pre-measurement fallback must inset the toolbar/status bars ({needle:?}): {pane_size:?}"
            );
        }
        for needle in ["panes.read", "pane_sizes", "sizes()", "rail_width(", "SPLIT_W", "drawer_h"] {
            assert!(
                !pane_size.contains(needle),
                "pane_size must not read the overlay centre slot or reconstruct panel widths ({needle:?}): {pane_size:?}"
            );
        }
        assert!(
            !pane_size.contains("theme::RIGHT_W") && !pane_size.contains("theme::LEFT_W"),
            "with the graph as a full-size underlay, no panel width is subtracted: {pane_size:?}"
        );

        let graph = production_source("graph_pane.rs");
        let pane = brace_block(&graph, "fn render_pane(");
        let fit = brace_block(&pane, "if view.fit_pending");
        assert!(
            fit.contains("pane_size("),
            "the first-frame fit must use the measured pane size: {fit:?}"
        );
        for needle in ["rail_width(", "SPLIT_W", "RIGHT_W"] {
            assert!(
                !fit.contains(needle),
                "the fit block must not repeat rail arithmetic ({needle:?}): {fit:?}"
            );
        }
    }

    /// Stage C structure pin: the flex_1 wrapper between toolbar and status bar
    /// is `relative`, paints the graph underlay FIRST (`graph-underlay`,
    /// absolute/inset_0) and the panels overlay SECOND (`panels-overlay`,
    /// absolute/inset_0), and the centre panel's child is the mandated
    /// `centre_overlay` local (editor / text-diff / transparent spacer).
    #[test]
    fn stage_c_graph_underlay_precedes_panels_overlay() {
        let view = production_source("view.rs");
        let render = function_source(&view, "fn render(");
        let toolbar_at = render.find("render_toolbar(self").expect("toolbar child in render");
        let flex_at = render[toolbar_at..].find(".flex_1()").map(|o| toolbar_at + o).expect("flex_1 shell wrapper after the toolbar");
        let underlay_at = render.find("\"graph-underlay\"").expect("graph-underlay id in render");
        assert!(flex_at < underlay_at, "the underlay must sit inside the flex_1 wrapper below the toolbar");
        let wrapper = &render[flex_at..underlay_at];
        assert!(wrapper.contains(".relative()"), "the flex_1 wrapper must be relative so the underlay/overlay can fill it: {wrapper:?}");
        // Each wrapper's own builder header (from its div() to its first
        // .child() carries the absolute-fill tokens.
        let header = |at: usize, _name: &str| -> String {
            let start = render[..at].rfind("div()").expect("wrapper div() before the named wrapper");
            let end = render[at..].find(".child(").map(|o| at + o).expect("wrapper .child( after the named wrapper");
            render[start..end].to_string()
        };
        let underlay = header(underlay_at, "graph-underlay");
        for needle in [".id(\"graph-underlay\")", ".absolute()", ".inset_0()"] {
            assert!(underlay.contains(needle), "the graph underlay must carry {needle:?}: {underlay:?}");
        }
        let overlay_at = render.find("\"panels-overlay\"").expect("panels-overlay id in render");
        assert!(underlay_at < overlay_at, "the graph underlay must paint before the panels overlay: underlay@{underlay_at} overlay@{overlay_at}");
        let overlay = header(overlay_at, "panels-overlay");
        for needle in [".id(\"panels-overlay\")", ".absolute()", ".inset_0()"] {
            assert!(overlay.contains(needle), "the panels overlay must carry {needle:?}: {overlay:?}");
        }
        assert!(render.find("v_resizable(\"shell\")").expect("shell group") > overlay_at, "the shell group must live inside the panels overlay");
        // The centre resizable panel mounts centre_overlay, not the old centre.
        let centre_at = render.find("let centre_overlay").expect("centre_overlay local in render");
        let spacer_at = render[centre_at..].find("div().size_full()").map(|o| centre_at + o).expect("transparent spacer in centre_overlay");
        let mount_at = render.find(".child(centre_overlay)").expect("centre panel must mount centre_overlay");
        assert!(spacer_at < mount_at, "centre_overlay must be defined before the centre panel mounts it");
        assert!(!render.contains("let center ="), "the old mutually-exclusive `center` local must be gone: {render:?}");
        let graph_at = render.find("graph_pane::render_pane(").expect("graph underlay content in render");
        assert!(graph_at < overlay_at || (underlay_at < graph_at && graph_at < overlay_at), "render_pane must be built for the underlay before the overlay: graph@{graph_at} underlay@{underlay_at} overlay@{overlay_at}");
    }

    #[test]
    fn minimum_sizes_stay_stable() {
        assert_eq!(theme::LEFT_W, 300.);
        assert_eq!(theme::RIGHT_W, 380.);
        assert_eq!(theme::DRAWER_H, 240.);
        assert_eq!(theme::MIN_RAIL_W, 240.);
        assert_eq!(theme::MIN_GRAPH_W, 320.);
        assert!(theme::MIN_RAIL_W < theme::RIGHT_W);
        assert!(theme::MIN_GRAPH_W >= 200.);
    }

    #[test]
    fn settings_modal_and_hide_connectors_toggle() {
        let view = production_source("view.rs");
        let struct_src = view
            .split("pub struct AppView {")
            .nth(1)
            .expect("AppView struct")
            .split("\n}")
            .next()
            .expect("end of AppView struct");
        for field in [
            "hide_connectors: bool",
            // Stage B: view mirrors settings.group_by_type (default true).
            "group_by_type: bool",
            "settings_open: bool",
            "actions_open: bool",
        ] {
            assert!(struct_src.contains(field), "AppView must own {field:?}");
        }
        let new = function_source(&view, "pub fn new(");
        for needle in [
            "hide_connectors: false",
            "group_by_type: true",
            "settings_open: false",
            "actions_open: false",
        ] {
            assert!(new.contains(needle), "AppView::new must start with {needle:?}");
        }

        let rebuild = function_source(&view, "fn rebuild_layout(");
        // Stage B: grouped mode routes through layout_by_type; flow mode keeps
        // the layout_visible projection with manual positions.
        assert!(
            rebuild.contains("layout_by_type(") && rebuild.contains("self.group_by_type"),
            "rebuild_layout must use layout_by_type when grouped: {rebuild:?}"
        );
        assert!(
            rebuild.contains("layout_by_type(") && rebuild.contains("self.hide_connectors"),
            "the grouped projection must still honour hide_connectors: {rebuild:?}"
        );
        assert!(
            rebuild.contains("layout_visible(") && rebuild.contains("self.hide_connectors"),
            "rebuild_layout must project through layout_visible with the toggle: {rebuild:?}"
        );
        assert!(rebuild.contains("self.positions"), "rebuild_layout must keep overrides: {rebuild:?}");
        assert!(
            !rebuild.contains("positions.clear") && !rebuild.contains("positions.retain"),
            "rebuild_layout must keep manual positions untouched (toggling back restores them): {rebuild:?}"
        );
        for name in ["fn apply_load(", "fn reset_positions("] {
            let function = function_source(&view, name);
            assert!(function.contains("rebuild_layout("), "{name} must rebuild: {function:?}");
        }
        let toggle = function_source(&view, "fn toggle_hide_connectors(");
        for needle in [
            "self.hide_connectors = !self.hide_connectors",
            "rebuild_layout(",
            "fit_pending = true",
            "cx.notify()",
            "Connector",
        ] {
            assert!(toggle.contains(needle), "toggle_hide_connectors must do {needle:?}: {toggle:?}");
        }
        assert!(
            toggle.contains("selected = None")
                || toggle.contains("selected.take()")
                || toggle.contains("clear_selection(")
                || toggle.contains("retain("),
            "toggle_hide_connectors must reconcile the selection when hiding connectors: {toggle:?}"
        );

        let panels = production_source("panels.rs");
        let toolbar = function_source(&panels, "fn render_toolbar(");
        for needle in [
            "Button::new(\"settings-button\")",
            "view.toggle_settings(window, cx)",
            "stop_propagation",
        ] {
            assert!(toolbar.contains(needle), "toolbar settings button needs {needle:?}: {toolbar:?}");
        }
        let settings = function_source(&panels, "fn render_settings(");
        for needle in [
            "Dialog::new(cx)",
            "Switch::new(\"setting-hide-connectors\")",
            "Button::new(\"settings-close\")",
            "Button::new(\"open-settings-file\")",
        ] {
            assert!(settings.contains(needle), "component settings dialog needs {needle:?}");
        }
        let toggle = function_source(&view, "fn toggle_settings(");
        for needle in [
            "settings_open = true",
            "filters_open = false",
            "actions_open = false",
            "search.active = false",
            "settings_open = false",
            "window.open_dialog(cx,",
            "window.close_dialog(cx)",
        ] {
            assert!(toggle.contains(needle), "toggle_settings needs {needle:?}: {toggle:?}");
        }

        let render = function_source(&view, "fn render(");
        assert!(
            render.contains(".child(panels::render_toolbar"),
            "the toolbar (with the filters popover and settings button) stays first: {render:?}"
        );
        assert!(
            !render.contains("render_settings(") && !render.contains("render_filters_menu("),
            "the Dialog and Popover mount through the dialog layer/toolbar, not as root children: {render:?}"
        );

        let on_key = function_source(&view, "fn on_key(");
        assert!(
            on_key.contains("key == \",\"") && on_key.contains("toggle_settings(window, cx)"),
            "⌘, must toggle the settings dialog: {on_key:?}"
        );
        let escape = on_key.find("Intent::Escape =>").expect("Escape arm in on_key");
        let arm = &on_key[escape..];
        let mut depth = 0i32;
        let mut end = arm.len();
        for (index, ch) in arm.char_indices() {
            match ch {
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        end = index + ch.len_utf8();
                        break;
                    }
                }
                _ => {}
            }
        }
        let arm = &arm[..end];
        let composer = arm
            .find("agent_composer")
            .expect("Escape must close the Stage C2 agent composer first");
        let settings = arm.find("settings_open").expect("Escape must close settings");
        let filters = arm.find("filters_open").expect("Escape must close filters");
        let selected = arm
            .find("selected = None")
            .or_else(|| arm.find("selected.take()"))
            .or_else(|| arm.find("clear_selection("))
            .expect("Escape must still deselect");
        assert!(
            composer < settings && settings < filters && filters < selected,
            "Escape order composer < settings < filters < selection, got {composer} / {settings} / {filters} / {selected}: {arm:?}"
        );
        if let Some(search) = arm.find("search.clear(") {
            assert!(
                filters < search && search < selected,
                "Escape must clear search between filters and selection: {arm:?}"
            );
        }
        let actions = arm.find("actions_open").expect("Escape must close the actions menu (Stage C)");
        assert!(
            actions < selected,
            "Escape must close actions before deselecting: {actions} / {selected}: {arm:?}"
        );

        let graph = production_source("graph_pane.rs");
        let select = function_source(&graph, "fn select(");
        assert!(
            select.contains("hide_connectors")
                && select.contains("Connector")
                && select.contains("return"),
            "select must early-return for a connector while hiding: {select:?}"
        );
        let pane = function_source(&graph, "fn render_pane(");
        let insert = pane.find("view.positions.insert(").expect("card-drag override in render_pane");
        let drag = &pane[insert..(insert + 400).min(pane.len())];
        assert!(drag.contains("rebuild_layout("), "card drags must relayout through rebuild_layout: {drag:?}");
    }

    #[test]
    fn drawer_tabs_and_terminal_default() {
        assert_eq!(super::DrawerTab::default(), super::DrawerTab::Terminal);

        let view = production_source("view.rs");
        let struct_at = view.find("pub struct AppView {").expect("AppView struct");
        let struct_end = struct_at + view[struct_at..].find("\n}").expect("end of AppView struct");
        let fields = &view[struct_at..struct_end];
        for field in [
            "terminal: Option<terminal::Session>",
            "terminal_error: Option<String>",
            "terminal_focused: bool",
            "drawer_tab: DrawerTab",
        ] {
            assert!(fields.contains(field), "AppView must own {field:?}");
        }
        let new = function_source(&view, "pub fn new(");
        for needle in [
            "terminal: None",
            "terminal_error: None",
            "terminal_focused: false",
        ] {
            assert!(new.contains(needle), "AppView::new must initialise {needle:?}");
        }
        assert!(
            new.contains("drawer_tab: DrawerTab::default()")
                || new.contains("drawer_tab: DrawerTab::Terminal"),
            "the drawer must start on the terminal tab"
        );
        let render = function_source(&view, "fn render(");
        let call_at = render.find("render_drawer(").expect("drawer child in render");
        let call = &render[call_at..(call_at + 160).min(render.len())];
        for argument in ["self", "window", "cx"] {
            assert!(call.contains(argument), "render_drawer must receive {argument:?}: {call:?}");
        }

        let panels = production_source("panels.rs");
        let drawer = function_source(&panels, "fn render_drawer(");
        for needle in [
            "\"drawer-tab-terminal\"",
            "\"drawer-tab-outputs\"",
            "\"drawer-tab-agent\"",
            "match view.drawer_tab",
        ] {
            assert!(drawer.contains(needle), "render_drawer must contain {needle:?}");
        }
        let terminal_at = drawer.find("DrawerTab::Terminal").expect("terminal match arm");
        let outputs_at = drawer.find("DrawerTab::Outputs").expect("outputs match arm");
        let agent_at = drawer.find("DrawerTab::Agent =>").expect("agent match arm");
        assert!(
            terminal_at < outputs_at && outputs_at < agent_at,
            "terminal tab must precede outputs tab, which precedes agent tab"
        );
        let terminal_arm = &drawer[terminal_at..outputs_at];
        let outputs_arm = &drawer[outputs_at..agent_at];
        let agent_arm = &drawer[agent_at..];
        assert!(
            !agent_arm.contains("\"terminal-pane\""),
            "the agent tab must not mount the terminal pane: {agent_arm:?}"
        );
        assert!(
            terminal_arm.contains("\"terminal-pane\"") || terminal_arm.contains("terminal_pane"),
            "only the terminal tab may mount the terminal pane: {terminal_arm:?}"
        );
        assert!(
            !outputs_arm.contains("\"terminal-pane\""),
            "the outputs tab must not mount the terminal pane: {outputs_arm:?}"
        );
        assert!(
            outputs_arm.contains("for run in &view.runs") || outputs_arm.contains("render_outputs("),
            "the outputs tab must keep the run log: {outputs_arm:?}"
        );
        assert!(
            panels.contains("for run in &view.runs") || panels.contains("view.runs.iter()"),
            "run log must still iterate view.runs"
        );
        assert!(
            panels.contains("run.header()") && panels.contains("run.body()"),
            "outputs must render the existing run entries"
        );
    }

    #[test]
    fn terminal_focus_routing_and_escape() {
        let view = production_source("view.rs");
        let on_key = function_source(&view, "fn on_key(");
        let terminal_at = on_key.find("terminal_focused").expect("terminal routing in on_key");
        let intent_at = on_key.find("intent(&modifiers").expect("intent parsing in on_key");
        let quit_at = [on_key.find("\"q\""), on_key.find("Intent::Quit")]
            .into_iter()
            .flatten()
            .filter(|index| *index < terminal_at)
            .min()
            .expect("cmd-q guard before terminal routing");
        assert!(quit_at < terminal_at, "cmd-q must quit even while the terminal is focused");
        assert!(terminal_at < intent_at, "terminal keys must be routed before Intent parsing");
        let block = &on_key[terminal_at..intent_at];
        for needle in ["\"v\"", "read_from_clipboard", "encode_key(", "write("] {
            assert!(block.contains(needle), "terminal key handling must contain {needle:?}: {block:?}");
        }
        let escape_at = block.find("\"escape\"").expect("Escape release in terminal routing");
        let escape_arm = &block[escape_at..];
        let unfocus_at = escape_arm
            .find("terminal_focused = false")
            .expect("Escape must release terminal focus");
        let write_at = [escape_arm.find("encode_key("), escape_arm.find("write(")]
            .into_iter()
            .flatten()
            .min();
        assert!(
            write_at.is_none_or(|index| unfocus_at < index),
            "Escape must not be written to the PTY: {escape_arm:?}"
        );

        let panels = production_source("panels.rs");
        let drawer = function_source(&panels, "fn render_drawer(");
        let pane_at = drawer.find("\"terminal-pane\"").expect("terminal pane id");
        // Extract the balanced on_mouse_down call rather than a fixed window:
        // Stage D seeds a drag selection in the same handler, after the focus
        // writes, so a byte window could cut the handler short.
        let down_at = pane_at
            + drawer[pane_at..]
                .find(".on_mouse_down(")
                .expect("terminal pane on_mouse_down");
        let handler = call_source(&drawer[down_at..], 0);
        assert!(handler.contains(".on_mouse_down("), "terminal pane must focus on press");
        for needle in ["terminal_focused = true", "search.active = false", "filters_open = false"] {
            assert!(handler.contains(needle), "terminal press must do {needle:?}: {handler:?}");
        }
    }

    #[test]
    fn terminal_paste_is_platform_aware() {
        let view = production_source("view.rs");
        let on_key = function_source(&view, "fn on_key(");
        let paste = on_key.find("\"v\" if").expect("v paste arm in on_key");
        let arrow = paste
            + on_key[paste..]
                .find("=>")
                .expect("end of the paste arm guard");
        let guard: String = on_key[paste..arrow]
            .chars()
            .filter(|ch| !ch.is_whitespace())
            .collect();
        assert!(guard.contains("\"v\""), "paste arm must match v: {guard:?}");
        assert!(guard.contains("platform"), "Cmd paste must remain: {guard:?}");
        let not_mac = guard
            .find("cfg!(not(target_os=\"macos\"))")
            .expect("Ctrl paste must be gated off macOS");
        let control = guard.find("control").expect("Ctrl paste must use control");
        assert!(
            not_mac < control,
            "control must be inside the not-macOS condition: {guard:?}"
        );
    }

    #[test]
    fn terminal_spawns_lazily_and_polls() {
        let panels = production_source("panels.rs");
        let drawer = function_source(&panels, "fn render_drawer(");
        assert!(
            drawer.contains("window: &mut Window") && drawer.contains("cx: &mut Context<AppView>"),
            "render_drawer must take window and cx for lazy spawn and polling"
        );
        let terminal_at = drawer.find("DrawerTab::Terminal").expect("terminal match arm");
        let outputs_at = drawer.find("DrawerTab::Outputs").expect("outputs match arm");
        let terminal_arm = &drawer[terminal_at..outputs_at];
        for needle in ["terminal.is_none()", "Session::spawn(", "grid_size(", "resize("] {
            assert!(terminal_arm.contains(needle), "lazy terminal setup needs {needle:?}: {terminal_arm:?}");
        }
        assert!(
            panels.contains("cx.spawn(") && panels.contains("drain(") && panels.contains("cx.notify()"),
            "the terminal poll task must drain PTY bytes and notify the view"
        );
        assert!(panels.contains("30"), "the terminal poll interval must be about 30ms");
    }

    /// The PTY task keeps running after the drawer closes; it must not repaint the whole
    /// window every 30ms while neither the drawer nor the terminal tab is visible.
    #[test]
    fn terminal_poll_stops_notifying_when_hidden() {
        let panels = production_source("panels.rs");
        let drawer = function_source(&panels, "fn render_drawer(");
        let spawn_at = drawer.find("cx.spawn(async move").expect("terminal poll task in render_drawer");
        let poll = &drawer[spawn_at..(spawn_at + 1400).min(drawer.len())];
        for needle in ["cx.notify()", "drawer_open", "drawer_tab"] {
            assert!(
                poll.contains(needle),
                "terminal poll task must check terminal visibility before notifying \
                 (missing {needle:?}): {poll:?}"
            );
        }
    }

    /// Stage B (redraw discipline) B1: the visible-terminal poll must stay silent while
    /// the PTY is idle. `Session::drain()` already reports whether bytes were fed, so the
    /// poll must capture it as `let changed = session.drain();` and guard the visible
    /// notify with that flag (`if visible && changed`); no unguarded
    /// `if visible { cx.notify(); }` may remain in the poll block (the exited branch
    /// included, which notifies on its own transition).
    #[test]
    fn terminal_poll_only_notifies_when_output_changed() {
        let panels = production_source("panels.rs");
        let drawer = function_source(&panels, "fn render_drawer(");
        let spawn_at = drawer.find("cx.spawn(async move").expect("terminal poll task in render_drawer");
        let poll = &drawer[spawn_at..(spawn_at + 1400).min(drawer.len())];
        let poll_n = poll
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        assert!(
            poll_n.contains("let changed = session.drain();"),
            "the terminal poll must capture drain()'s fed flag as `let changed = session.drain();`: {poll:?}"
        );
        assert!(
            poll_n.contains("if visible && changed"),
            "the terminal poll must notify only when visible AND the drain fed new output (`if visible && changed`): {poll:?}"
        );
        assert!(
            !poll_n.contains("if visible { cx.notify(); }"),
            "no unguarded `if visible {{ cx.notify(); }}` may remain in the terminal poll block: {poll:?}"
        );
    }

    /// Stage B B4 (instrumentation): `AppView` carries a `render_count` that starts at 0
    /// and increments exactly at the top of `render()`, so redraw behaviour can be measured.
    #[test]
    fn app_view_render_count_starts_at_zero_and_increments_in_render() {
        let view = production_source("view.rs");
        let app_view = brace_block(&view, "pub struct AppView {");
        assert!(
            app_view.contains("render_count: usize"),
            "AppView must own a `render_count: usize` field: {app_view:?}"
        );
        let new = function_source(&view, "pub fn new(");
        assert!(
            new.contains("render_count: 0"),
            "AppView::new must initialise `render_count: 0`: {new:?}"
        );
        let render = function_source(&view, "fn render(");
        assert!(
            render.contains("self.render_count += 1"),
            "render() must increment the counter once per call (`self.render_count += 1`): {render:?}"
        );
    }

    /// Stage B B3 (canvas cache, view side): `AppView` owns the mandated
    /// `canvas_draws_cache: Option<(CanvasCacheKey, Arc<CanvasDraws>)>` slot (initially
    /// `None`) plus a `layout_rev: u64` (initially 0) that `rebuild_layout` bumps on every
    /// rebuild, so the cache key can tell a stale layout from a live one.
    #[test]
    fn canvas_draws_cache_field_and_layout_rev_increment() {
        let view = production_source("view.rs");
        let app_view = brace_block(&view, "pub struct AppView {");
        for needle in [
            "canvas_draws_cache",
            "Arc<CanvasDraws>",
            "CanvasCacheKey",
            "layout_rev: u64",
        ] {
            assert!(
                app_view.contains(needle),
                "AppView must own the canvas-draws cache slot / layout revision (missing {needle:?}): {app_view:?}"
            );
        }
        let new = function_source(&view, "pub fn new(");
        for needle in ["canvas_draws_cache:", "layout_rev: 0"] {
            assert!(
                new.contains(needle),
                "AppView::new must initialise {needle:?}: {new:?}"
            );
        }
        let rebuild = function_source(&view, "fn rebuild_layout(");
        let rebuild_compact: String = rebuild.chars().filter(|ch| !ch.is_whitespace()).collect();
        assert!(
            rebuild_compact.contains("self.layout_rev+=1")
                || rebuild_compact.contains("self.layout_rev=self.layout_rev.wrapping_add(1)"),
            "rebuild_layout must bump the layout revision (`self.layout_rev += 1`): {rebuild:?}"
        );
    }

    #[test]
    fn terminal_wheel_scrolls_and_typing_returns_to_the_bottom() {
        let view = production_source("view.rs");
        let struct_at = view.find("pub struct AppView {").expect("AppView struct");
        let struct_end = struct_at + view[struct_at..].find("\n}").expect("end of AppView struct");
        let fields = &view[struct_at..struct_end];
        for field in ["terminal_scroll: usize", "terminal_scroll_rem: f32"] {
            assert!(fields.contains(field), "AppView must own {field:?}");
        }
        let new = function_source(&view, "pub fn new(");
        for needle in ["terminal_scroll: 0", "terminal_scroll_rem: 0."] {
            assert!(new.contains(needle), "AppView::new must initialise {needle:?}");
        }

        let on_key = function_source(&view, "fn on_key(");
        let terminal_at = on_key.find("terminal_focused").expect("terminal routing in on_key");
        let intent_at = on_key.find("intent(&modifiers").expect("intent parsing in on_key");
        let block = &on_key[terminal_at..intent_at];
        for needle in ["terminal_scroll = 0", "terminal_scroll_rem = 0.", "scroll_to(0)"] {
            assert!(block.contains(needle), "terminal keys must handle {needle:?}: {block:?}");
        }
        let mut offset = 0;
        while let Some(write_at) = block[offset..].find(".write(") {
            let write_at = offset + write_at;
            let before = &block[write_at.saturating_sub(900)..write_at];
            assert!(
                before.contains("terminal_scroll = 0")
                    && before.contains("terminal_scroll_rem = 0."),
                "every terminal write must first return to the bottom: {before:?}"
            );
            offset = write_at + 1;
        }

        let panels = production_source("panels.rs");
        let drawer = function_source(&panels, "fn render_drawer(");
        let pane_at = drawer.find("\"terminal-pane\"").expect("terminal pane id");
        let wheel_at = drawer.find(".on_scroll(").expect("terminal wheel handler");
        assert!(wheel_at > pane_at, "wheel handling must be attached to the terminal pane");
        let wheel = &drawer[wheel_at..(wheel_at + 900).min(drawer.len())];
        for needle in [
            "scroll_delta(",
            "scroll_to(",
            "terminal_scroll",
            "terminal_scroll_rem",
            "cx.stop_propagation()",
        ] {
            assert!(wheel.contains(needle), "wheel handler must use {needle:?}: {wheel:?}");
        }

        let bottom_at = drawer.find("\"terminal-scroll-bottom\"").expect("scroll-bottom button");
        let button =
            &drawer[bottom_at.saturating_sub(500)..(bottom_at + 900).min(drawer.len())];
        assert!(
            button.contains("terminal_scroll > 0"),
            "the bottom button must only appear while scrolled back: {button:?}"
        );
        assert!(
            button.contains("terminal_scroll = 0") && button.contains("terminal_scroll_rem = 0."),
            "the bottom button must clear scroll and remainder: {button:?}"
        );
    }

    #[test]
    fn terminal_cursor_is_steady_and_contrasting() {
        let view = production_source("view.rs");
        let struct_at = view.find("pub struct AppView {").expect("AppView struct");
        let struct_end = struct_at + view[struct_at..].find("\n}").expect("end of AppView struct");
        let fields = &view[struct_at..struct_end];
        for gone in ["terminal_cursor_on", "terminal_blink_task"] {
            assert!(
                !fields.contains(gone),
                "the cursor must be steady: AppView must not carry {gone}"
            );
        }
        assert!(
            !view.contains("terminal_cursor_on") && !view.contains("terminal_blink_task"),
            "no blink task or cursor flag may remain in view.rs"
        );

        let panels = production_source("panels.rs");
        assert!(
            !panels.contains("terminal_cursor_on"),
            "panels.rs must render the cursor unconditionally, not from a blink flag"
        );
        let drawer = function_source(&panels, "fn render_drawer(");
        // Stage D may restructure the terminal row loop to split runs at
        // selection boundaries (per-cell segmentation replacing the old
        // cursor_here 3-way split). Preserve the intent -- a steady cursor in
        // explicit BACKGROUND-on-ACCENT colours via push_terminal_run, never
        // the inverse-only marker -- over the row-loop region, not the old
        // local variable name or a count of call sites.
        let terminal_at = drawer
            .find("DrawerTab::Terminal =>")
            .expect("terminal arm in render_drawer");
        let outputs_at = drawer[terminal_at..]
            .find("DrawerTab::Outputs =>")
            .map(|offset| terminal_at + offset)
            .unwrap_or(drawer.len());
        let arm = &drawer[terminal_at..outputs_at];
        let row_at = arm
            .find("for row in")
            .or_else(|| arm.find("row_runs(screen"))
            .expect("terminal row loop rendering");
        let cursor_end = arm[row_at..]
            .find("if !line.is_empty()")
            .map(|offset| row_at + offset)
            .unwrap_or(arm.len());
        let code = &arm[row_at..cursor_end];
        for needle in [
            "hide_cursor()",
            "theme::BACKGROUND",
            "theme::ACCENT",
            "push_terminal_run(",
        ] {
            assert!(code.contains(needle), "cursor runs need {needle:?}: {code:?}");
        }
        let mut offset = 0;
        let mut calls = 0;
        while let Some(call_at) = code[offset..].find("push_terminal_run(") {
            let call_at = offset + call_at;
            let call = call_source(code, call_at);
            let open = call.find('(').expect("call opening paren");
            let close = call.rfind(')').expect("call closing paren");
            let args = &call[open + 1..close];
            let last = args
                .trim_end()
                .trim_end_matches(',')
                .trim_end()
                .rsplit(',')
                .next()
                .unwrap_or("")
                .trim();
            assert!(
                last != "true",
                "the inverse-only cursor marker must be replaced by explicit colours: {call:?}"
            );
            calls += 1;
            offset = call_at + 1;
        }
        assert!(calls >= 1, "cursor rendering must still emit styled runs: {code:?}");
    }

    #[test]
    fn stage_d_terminal_selection_state_is_initialized() {
        let view = production_source("view.rs");
        let compact_all: String = view.chars().filter(|ch| !ch.is_whitespace()).collect();
        for needle in [
            "terminal_selection:Option<terminal::TermSelection>",
            "terminal_pane_origin:(f32,f32)",
        ] {
            assert!(
                compact_all.contains(needle),
                "AppView must own {needle:?} (terminal selection state): {view:?}"
            );
        }
        let new = function_source(&view, "pub fn new(");
        let compact_new: String = new.chars().filter(|ch| !ch.is_whitespace()).collect();
        for needle in ["terminal_selection:None", "terminal_pane_origin:(0.,0.)"] {
            assert!(
                compact_new.contains(needle),
                "AppView::new must initialise {needle:?}: {new:?}"
            );
        }
    }

    /// The terminal branch of on_key, whitespace-compacted, up to intent parsing.
    fn stage_d_terminal_key_block(view: &str) -> String {
        let on_key = function_source(view, "fn on_key(");
        let compact: String = on_key.chars().filter(|ch| !ch.is_whitespace()).collect();
        let terminal_at = compact
            .find("ifself.terminal_focused")
            .expect("terminal branch in on_key");
        let intent_at = compact
            .find("intent(&modifiers")
            .expect("intent parsing in on_key");
        assert!(terminal_at < intent_at, "terminal routing must precede intent parsing");
        compact[terminal_at..intent_at].to_string()
    }

    #[test]
    fn stage_d_terminal_copy_arm_copies_selection_before_encode() {
        let view = production_source("view.rs");
        let block = stage_d_terminal_key_block(&view);

        // The copy arm is the platform (Cmd) / non-macOS Ctrl "c" arm, mirroring
        // the paste "v" arm's guard shape.
        let copy_at = ["\"c\"if", "\"c\"&&", "key==\"c\""]
            .iter()
            .filter_map(|needle| block.find(needle))
            .min()
            .unwrap_or_else(|| panic!("terminal copy arm for \"c\" in on_key: {block:?}"));
        let encode_at = block
            .find("encode_key(")
            .unwrap_or_else(|| panic!("encode fallthrough in terminal branch: {block:?}"));
        assert!(
            copy_at < encode_at,
            "copying the selection must be intercepted before the encode fallthrough: {block:?}"
        );
        let copy_arm = &block[copy_at..encode_at];
        for needle in [
            "\"c\"",
            "platform",
            "cfg!(not(target_os=\"macos\"))",
            "control",
            "terminal_selection",
            "selected_text(",
            "screen()",
            "write_to_clipboard",
            "ClipboardItem::new_string",
            "cx.stop_propagation()",
        ] {
            assert!(
                copy_arm.contains(needle),
                "terminal copy arm must contain {needle:?} before encode fallthrough: {copy_arm:?}"
            );
        }
        let selected_at = copy_arm.find("selected_text(").expect("selected_text in copy arm");
        let write_at = copy_arm
            .find("write_to_clipboard")
            .expect("write_to_clipboard in copy arm");
        let clipboard_at = copy_arm
            .find("ClipboardItem::new_string")
            .expect("ClipboardItem::new_string in copy arm");
        assert!(
            selected_at < write_at,
            "the selected text must be computed before it is written to the clipboard: {copy_arm:?}"
        );
        assert!(
            write_at < clipboard_at,
            "the clipboard must be written with ClipboardItem::new_string: {copy_arm:?}"
        );
    }

    #[test]
    fn stage_d_typing_to_terminal_clears_selection() {
        let view = production_source("view.rs");
        let block = stage_d_terminal_key_block(&view);
        let encode_at = block
            .find("encode_key(")
            .unwrap_or_else(|| panic!("encode branch in terminal key handling: {block:?}"));
        let write_rel = block[encode_at..]
            .find(".write(")
            .unwrap_or_else(|| panic!("terminal write in the bytes-sent branch: {block:?}"));
        let sent = &block[encode_at..encode_at + write_rel];
        assert!(
            sent.contains("terminal_selection=None"),
            "typing (the bytes-sent branch, between encode_key and write) must clear \
             terminal_selection: {sent:?}"
        );
    }

    #[test]
    fn drawer_autofocuses_terminal_and_ctrl_backquote_toggles() {
        fn enclosing_block(source: &str, at: usize) -> &str {
            let open = source[..at].rfind('{').unwrap_or(0);
            let mut depth = 0i32;
            for (offset, ch) in source[open..].char_indices() {
                match ch {
                    '{' => depth += 1,
                    '}' => {
                        depth -= 1;
                        if depth == 0 {
                            return &source[open..open + offset + 1];
                        }
                    }
                    _ => {}
                }
            }
            &source[open..]
        }

        let view = production_source("view.rs");
        let render = function_source(&view, "fn render(");
        let id_at = render
            .find("Button::new(\"drawer-toggle\")")
            .expect("footer drawer-toggle Button in render");
        let listener_at = id_at
            + render[id_at..]
                .find(".on_click(")
                .expect("drawer-toggle click handler");
        let toggle = call_source(render, listener_at + ".on_click".len());

        assert!(
            toggle.contains("DrawerTab::Terminal"),
            "opening via the footer drawer-toggle must guard on DrawerTab::Terminal"
        );
        assert!(
            toggle.contains("terminal_focused = true"),
            "opening via the footer drawer-toggle must set terminal_focused = true"
        );
        assert!(
            toggle.contains("window.focus(&view.focus, cx)"),
            "opening via the footer drawer-toggle must focus the view for terminal input"
        );
        assert!(
            toggle.contains("terminal_focused = false"),
            "closing via the footer drawer-toggle must set terminal_focused = false"
        );

        let on_key = function_source(&view, "fn on_key(");
        let terminal_at = on_key
            .find("if self.terminal_focused")
            .expect("terminal-focus branch in on_key");
        let search_at = on_key
            .find("if self.search.active")
            .expect("search branch in on_key");
        let cut = terminal_at.min(search_at);
        let prelude = &on_key[..cut];
        assert!(
            prelude.contains("modifiers.control"),
            "on_key must check modifiers.control before terminal and search routing"
        );
        assert!(
            prelude.contains("\"`\"") || prelude.contains("key_char"),
            "on_key must check the backquote key or key_char before terminal and search routing"
        );

        let shortcut = &on_key[..cut];
        let close_at = shortcut
            .find("drawer_open = false")
            .expect("ctrl-backquote close branch must set drawer_open = false");
        let open_at = shortcut
            .find("drawer_open = true")
            .expect("ctrl-backquote open branch must set drawer_open = true");
        let open_branch = enclosing_block(shortcut, open_at);
        let close_branch = enclosing_block(shortcut, close_at);
        assert!(
            open_branch.contains("DrawerTab::Terminal"),
            "ctrl-backquote opening must switch to DrawerTab::Terminal"
        );
        assert!(
            open_branch.contains("terminal_focused = true") && open_branch.contains("window.focus(&self.focus, cx)"),
            "ctrl-backquote opening must set terminal_focused = true and focus the view"
        );
        assert!(
            close_branch.contains("terminal_focused = false"),
            "ctrl-backquote closing must set terminal_focused = false"
        );
        let tail = &shortcut[close_at.max(open_at)..];
        let common_tail = tail.contains("cx.notify()") && tail.contains("cx.stop_propagation()");
        assert!(
            (open_branch.contains("cx.notify()") && close_branch.contains("cx.notify()"))
                || common_tail,
            "every ctrl-backquote branch must notify"
        );
        assert!(
            (open_branch.contains("cx.stop_propagation()")
                && close_branch.contains("cx.stop_propagation()"))
                || common_tail,
            "every ctrl-backquote branch must stop propagation"
        );
    }

    #[test]
    fn gpui_editor_opens_replaces_the_pane_and_owns_the_keys() {
        let header = theme::EDITOR_HEADER_H;
        assert!(
            (28.0..=34.0).contains(&header),
            "theme::EDITOR_HEADER_H must be a 28-34px header row, got {header}"
        );

        let view = production_source("view.rs");
        let struct_at = view.find("pub struct AppView {").expect("AppView struct");
        let struct_end = struct_at + view[struct_at..].find("\n}").expect("end of AppView struct");
        let fields = &view[struct_at..struct_end];
        for field in [
            "pub(crate) editor: Option<crate::editor::Session>",
            "pub(crate) editor_sub: Option<Subscription>",
            "pub(crate) editor_focus: bool",
        ] {
            assert!(fields.contains(field), "AppView must own {field:?}");
        }
        for old in ["native_editor", "editor_poll", "editor_dirty"] {
            assert!(!fields.contains(old), "AppView must drop the old {old:?} field: {fields:?}");
        }
        let new = function_source(&view, "pub fn new(");
        for needle in ["editor: None", "editor_sub: None", "editor_focus: false"] {
            assert!(new.contains(needle), "AppView::new must initialise {needle:?}");
        }
        assert!(
            !new.contains("on_action(") && !new.contains("Command::"),
            "AppView::new must use element-level actions, not global action handlers"
        );

        let open = function_source(&view, "fn open_editor(");
        for needle in [
            "path: PathBuf", "window: &mut Window", "cx: &mut Context<Self>",
            "replace_decision(", "read_to_string(", "self.notice",
            "editor_sub = None", "editor = None", "Session::open(",
            "cx.subscribe(", "InputEvent", "session.focus(",
            "editor_focus = false", "search.active = false",
            "filters_open = false", "settings_open = false",
            "terminal_focused = false", "editing ",
        ] {
            assert!(open.contains(needle), "open_editor must do {needle:?}: {open:?}");
        }

        let render = function_source(&view, "fn render(");
        // Stage C: the editor is chosen inside `centre_overlay` (the overlay
        // centre slot); the graph moved to the underlay painted before it, so
        // the editor branch no longer precedes a graph fallback in the centre.
        let centre_at = render.find("let centre_overlay").expect("centre_overlay local in render");
        let editor_at = render[centre_at..].find("self.editor.is_some()").map(|o| centre_at + o).expect("editor pane choice");
        let panel_at = render.find("panels::render_editor(").expect("editor header in render");
        let graph_at = render.find("graph_pane::render_pane(").expect("graph underlay");
        let overlay_at = render.find("\"panels-overlay\"").expect("panels overlay wrapper in render");
        assert!(
            editor_at < panel_at && graph_at < overlay_at,
            "render must choose the gpui editor pane in centre_overlay and paint the graph in the underlay before the overlay"
        );
        assert!(
            !render.contains("layout_editor("),
            "the gpui editor is an element; render must not place an AppKit subview"
        );
        let focus_at = render.find("if self.editor_focus").expect("editor focus handoff in render");
        let handoff = &render[focus_at..(focus_at + 400).min(render.len())];
        assert!(
            handoff.contains("window.focus(&self.focus, cx)") && handoff.contains("editor_focus = false"),
            "a pending editor_focus must focus gpui once and clear the flag: {handoff:?}"
        );
    }

    #[test]
    fn open_editor_drops_the_previous_session_before_opening() {
        let view = production_source("view.rs");
        let open = function_source(&view, "fn open_editor(");
        let drop_at = ["editor_sub = None", "editor = None"]
            .iter()
            .filter_map(|needle| open.find(needle))
            .max();
        let session_open_at = open.find("Session::open(");
        let subscribe_at = open.find("cx.subscribe(");
        let focus_at = open.find("session.focus(");
        assert!(
            matches!((drop_at, session_open_at), (Some(drop), Some(next)) if drop < next),
            "the old subscription/session must be dropped before Session::open: {open:?}"
        );
        assert!(
            matches!((session_open_at, subscribe_at, focus_at),
                (Some(open_at), Some(sub), Some(focus)) if open_at < sub && sub < focus),
            "open, subscribe to InputEvent, then focus the new editor: {open:?}"
        );
        let guard_at = open
            .find("replace_decision(")
            .zip(open.find("is_dirty()"))
            .map(|(decision, dirty)| decision.max(dirty));
        assert!(
            matches!((guard_at, drop_at), (Some(guard), Some(drop)) if guard < drop),
            "the replace_decision/is_dirty guard must run before dropping the old session so dirty buffers are refused: {open:?}"
        );
    }

    #[test]
    fn editor_actions_save_confirm_discard_and_quit() {
        let view = production_source("view.rs");
        let save = function_source(&view, "fn save_editor(");
        for needle in [
            "self.editor", ".save(cx)", "saved ", "self.notice = None",
            "self.reload(cx)", "self.notice = Some(", "cx.notify()",
        ] {
            assert!(save.contains(needle), "save_editor must do {needle:?}: {save:?}");
        }
        let write_at = save.find(".save(cx)").expect("session save");
        let notice_at = save.find("self.notice = None").expect("cleared notice");
        let reload_at = save.find("self.reload(cx)").expect("reload after save");
        assert!(
            write_at < notice_at && notice_at < reload_at,
            "save, then clear the notice, then reload: {save:?}"
        );
        assert!(
            !save.contains("close_editor(") && !save.contains("editor = None"),
            "a failed save must keep the buffer open and dirty: {save:?}"
        );

        let close = function_source(&view, "fn request_close_editor(");
        for needle in [
            "esc_action(", "is_dirty()", "warn()", "Esc::Warn",
            "arm_warning()", "UNSAVED_NOTICE", "Esc::Close",
            "close_editor(", "cx.notify()",
        ] {
            assert!(close.contains(needle), "request_close_editor must do {needle:?}: {close:?}");
        }
        let warn_at = close.find("Esc::Warn").expect("warn arm");
        let discard_at = close.find("Esc::Close").expect("discard arm");
        assert!(warn_at < discard_at, "warn before discard: {close:?}");

        let quit = function_source(&view, "fn request_quit(");
        for needle in [
            "quit_action(", "UNSAVED_QUIT_NOTICE", "Esc::Warn",
            "arm_warning()", "Esc::Close", "cx.quit()", "None",
        ] {
            assert!(quit.contains(needle), "request_quit must do {needle:?}: {quit:?}");
        }
        assert!(
            quit.find("cx.quit()").unwrap() > quit.find("Esc::Close").unwrap(),
            "quit only after the confirmation action allows it: {quit:?}"
        );

        let close = function_source(&view, "fn close_editor(");
        for needle in ["editor_sub = None", "editor = None", "editor_focus = true", "notice = None"] {
            assert!(close.contains(needle), "close_editor must do {needle:?}: {close:?}");
        }
    }

    #[test]
    fn quit_confirmation_must_repaint() {
        // The first ⌘q on a dirty buffer only arms the confirmation. GPUI does not
        // invalidate a view just because an element-level action ran, so the warn arm
        // must notify; otherwise the notice/warning badge stays invisible until an
        // unrelated repaint and a second ⌘q quits without a visible prompt.
        let view = production_source("view.rs");
        let quit = function_source(&view, "fn request_quit(");
        let warn_at = quit.find("Esc::Warn").expect("warn arm in request_quit");
        let close_at = quit.find("Esc::Close").expect("close arm in request_quit");
        assert!(warn_at < close_at, "warn arm must precede quit: {quit:?}");
        let warn_arm = &quit[warn_at..close_at];
        assert!(
            warn_arm.contains("cx.notify()"),
            "arming the quit confirmation must repaint the app view: {warn_arm:?}"
        );
    }

    #[test]
    fn editor_changed_notifies_only_when_dirty_marker_changes() {
        let view = production_source("view.rs");
        let changed = function_source(&view, "fn editor_changed(");
        for needle in ["refresh_dirty(", "self.notice = None", "cx.notify()"] {
            assert!(
                changed.contains(needle),
                "editor_changed must do {needle:?}: {changed:?}"
            );
        }

        // Mechanically track brace scopes: a notify is legal only when an enclosing `if`
        // mentions the refresh result. A bare notify outside that scope would repaint on
        // every keystroke even when the dirty marker did not change.
        let change_tokens = ["refresh_dirty", "changed", "dirty"];
        let mut scopes = vec![false];
        let mut unguarded = Vec::new();
        for (number, line) in changed.lines().enumerate() {
            let if_at = line.find("if ");
            let guard = if_at.is_some()
                && change_tokens.iter().any(|token| line.contains(token));
            let notify_at = line.find("cx.notify()");
            let in_guard = scopes.iter().any(|&guarded| guarded)
                || notify_at.zip(if_at).is_some_and(|(notify, branch)| branch < notify && guard);
            if notify_at.is_some() && !in_guard {
                unguarded.push(number + 1);
            }
            for (offset, ch) in line.char_indices() {
                match ch {
                    '{' => {
                        let opens_guard = guard && if_at.is_some_and(|branch| branch < offset);
                        let inherited = *scopes.last().unwrap_or(&false);
                        scopes.push(if opens_guard { true } else { inherited });
                    }
                    '}' if scopes.len() > 1 => {
                        scopes.pop();
                    }
                    _ => {}
                }
            }
        }
        assert!(
            unguarded.is_empty(),
            "every cx.notify() in editor_changed must sit inside a refresh_dirty/changed guard: {unguarded:?}: {changed:?}"
        );
    }

    #[test]
    fn toggle_diff_text_wrap_only_acts_while_a_text_diff_is_open() {
        let view = production_source("view.rs");
        let toggle = function_source(&view, "fn toggle_diff_text_wrap(");
        for needle in [
            "cx: &mut Context<Self>",
            "self.diff_text_viewer.is_none()",
            "self.diff_text_wrap = !self.diff_text_wrap",
            "wrap {state}",
            "cx.notify()",
        ] {
            assert!(
                toggle.contains(needle),
                "toggle_diff_text_wrap must contain {needle:?}: {toggle:?}"
            );
        }
        let init = function_source(&view, "pub fn new(");
        assert!(
            init.contains("diff_text_wrap: false"),
            "the diff viewer starts unwrapped: {init:?}"
        );
        let on_key = function_source(&view, "fn on_key(");
        assert!(
            on_key.contains("toggle_diff_text_wrap(cx)"),
            "alt-z must toggle diff wrapping while the viewer is open: {on_key:?}"
        );
        let key_at = on_key.find("toggle_diff_text_wrap(cx)").expect("alt-z arm");
        let arm_start = on_key[..key_at].rfind("if key == \"z\"").unwrap_or(0);
        let arm = &on_key[arm_start..key_at];
        assert!(
            arm.contains("self.diff_text_viewer.is_some()") && arm.contains("!self.terminal_focused"),
            "alt-z for the diff viewer must require an open viewer and no terminal focus: {arm:?}"
        );
    }

    #[test]
    fn toggle_editor_wrap_toasts_on_and_off() {
        let view = production_source("view.rs");
        let wrap = function_source(&view, "fn toggle_editor_wrap(");
        for needle in [
            "window: &mut Window", "cx: &mut Context<Self>",
            "toggle_wrap(window, cx)", "wrap_enabled()",
            "wrap ", "\"on\"", "\"off\"", "cx.notify()",
        ] {
            assert!(
                wrap.contains(needle),
                "toggle_editor_wrap must do {needle:?}: {wrap:?}"
            );
        }
        let toggle_at = wrap.find("toggle_wrap(window, cx)").expect("session wrap toggle");
        let toast_at = wrap.find("self.toast = Some(").expect("wrap toast");
        assert!(toggle_at < toast_at, "toggle before reporting the new state: {wrap:?}");
        assert!(
            !wrap.contains("Command::") && !wrap.contains("queue("),
            "the gpui editor handles its own keys; no command queue is needed: {wrap:?}"
        );
    }

    #[test]
    fn on_key_editor_guard_yields_to_the_terminal() {
        let view = production_source("view.rs");
        let on_key = function_source(&view, "fn on_key(");
        let at = on_key
            .find("if self.editor.is_some()")
            .expect("editor guard in on_key");
        let open = on_key[at..]
            .find('{')
            .map(|index| at + index)
            .expect("editor guard body");
        let guard: String = on_key[at..=open]
            .chars()
            .filter(|ch| !ch.is_whitespace())
            .collect();
        assert_eq!(
            guard, "ifself.editor.is_some()&&!self.terminal_focused{",
            "the editor must own keys unless the terminal is focused: {guard:?}"
        );
        let body: String = on_key[open..(open + 400).min(on_key.len())]
            .chars()
            .filter(|ch| !ch.is_whitespace())
            .collect();
        assert!(
            body.contains("\"escape\"")
                && body.contains("request_close_editor(")
                && body.contains("return;"),
            "Escape must request a close and every editor-owned key must return before terminal/search/intent routing: {body:?}"
        );
        let terminal_at = on_key.find("if self.terminal_focused").expect("terminal routing");
        let search_at = on_key.find("if self.search.active").expect("search routing");
        let intent_at = on_key.find("intent(&modifiers").expect("intent routing");
        assert!(
            at < terminal_at.min(search_at).min(intent_at),
            "the editor guard must run before terminal/search/intent routing"
        );
    }

    #[test]
    fn terminal_toggle_helper_survives_the_editor_refactor() {
        let view = production_source("view.rs");
        let on_key = function_source(&view, "fn on_key(");
        let needs = [
            "drawer_open = true",
            "drawer_open = false",
            "DrawerTab::Terminal",
            "terminal_focused = true",
            "terminal_focused = false",
            "window.focus(",
            "cx.notify()",
        ];
        let helper = view.match_indices("fn ").find_map(|(at, _)| {
            let name: String = view[at + 3..]
                .chars()
                .take_while(|ch| ch.is_alphanumeric() || *ch == '_')
                .collect();
            let body = function_source(&view, &format!("fn {name}("));
            if needs.iter().all(|needle| body.contains(needle))
                && on_key.contains(&format!("{name}("))
            {
                Some(name)
            } else {
                None
            }
        }).unwrap_or_else(|| {
            panic!("extract a terminal-toggle helper shared by on_key and the shortcut: {view:?}")
        });
        let toggle = function_source(&view, &format!("fn {helper}("));
        assert!(
            toggle.contains("window.focus(&self.focus, cx)"),
            "the terminal toggle must focus the view with the new gpui signature: {toggle:?}"
        );
        assert!(
            !view.contains("window.focus(&self.focus)")
                && !view.contains("window.focus(&view.focus)"),
            "every window.focus call in src/view.rs must pass cx"
        );
    }

    #[test]
    fn closing_the_terminal_hands_the_keys_back_to_the_editor() {
        let view = production_source("view.rs");
        let toggle = function_source(&view, "fn toggle_terminal(");
        let close_at = toggle
            .find("drawer_open = false")
            .expect("toggle_terminal must close the drawer");
        let open_at = toggle
            .find("drawer_open = true")
            .expect("toggle_terminal must open the drawer");
        let close_branch = &toggle[close_at..open_at.min(toggle.len())];
        assert!(
            close_branch.contains("focus_keys("),
            "closing the terminal must hand the keys back: {close_branch:?}"
        );

        // One helper decides where the keys go, so every release path agrees.
        let helper = function_source(&view, "fn focus_keys(");
        for needle in [
            "self.editor.as_ref()", "session.focus(window, cx)", "window.focus(&self.focus, cx)",
        ] {
            assert!(
                helper.contains(needle),
                "focus_keys must prefer the open editor and otherwise the root view: missing {needle:?}: {helper:?}"
            );
        }

        // Releasing the terminal with Esc must not strand the keyboard on the root.
        let on_key = function_source(&view, "fn on_key(");
        let terminal_at = on_key
            .find("if self.terminal_focused")
            .expect("terminal branch in on_key");
        let terminal_branch = &on_key[terminal_at..];
        let escape_end = terminal_branch
            .find("\"v\"")
            .unwrap_or(terminal_branch.len());
        assert!(
            terminal_branch[..escape_end].contains("focus_keys("),
            "Esc in the terminal must hand the keys back: {terminal_branch:?}"
        );

        // Switching the drawer away from the terminal is the same release.
        let panels = production_source("panels.rs");
        assert!(
            panels.contains("focus_keys("),
            "the drawer tab switch must hand the keys back too"
        );
    }

    #[test]
    fn footer_drawer_close_returns_keys_to_an_open_editor() {
        // The footer toggle is a second way to close the terminal drawer; it must hand
        // the keys back exactly like toggle_terminal does, or typing lands on the root.
        let view = production_source("view.rs");
        let render = function_source(&view, "fn render(");
        let id_at = render
            .find("Button::new(\"drawer-toggle\")")
            .expect("drawer-toggle in render");
        let listener_at = id_at
            + render[id_at..]
                .find(".on_click(")
                .expect("drawer-toggle click listener");
        let rest = &render[listener_at..];
        let end = rest.find("}))").unwrap_or(rest.len());
        let listener = &rest[..end];
        let open_at = listener
            .find("if view.drawer_open")
            .expect("footer toggle open branch");
        let else_at = listener[open_at..]
            .find("} else {")
            .map(|offset| open_at + offset)
            .expect("footer toggle close branch");
        let close_branch = &listener[else_at..];
        let returns_focus = close_branch.contains("focus_keys(")
            || close_branch.contains("toggle_terminal(window, cx)");
        assert!(
            returns_focus,
            "closing the drawer with the footer toggle must focus an open editor: {close_branch:?}"
        );
    }

    #[test]
    fn editor_actions_and_keybindings_move_to_the_element_tree() {
        let view = production_source("view.rs");
        let actions = view
            .lines()
            .find(|line| line.contains("gpui::actions!"))
            .unwrap_or_else(|| panic!("src/view.rs must declare gpui actions"));
        for name in ["Quit", "SaveEditor", "CloseEditor", "ToggleWrap"] {
            assert!(actions.contains(name), "actions! must declare {name:?}: {actions:?}");
        }

        let new = function_source(&view, "pub fn new(");
        let at = new.find("cx.bind_keys(").expect("keybindings in AppView::new");
        let bindings = &new[at..(at + 900).min(new.len())];
        for token in [
            "cmd-q", "Quit", "cmd-s", "SaveEditor", "alt-z", "ToggleWrap",
            "escape", "CloseEditor", "\"Input\"", "KeyBinding::new",
        ] {
            assert!(bindings.contains(token), "bind_keys must map {token:?}: {bindings:?}");
        }
        for (key, action) in [
            ("cmd-s", "SaveEditor"),
            ("alt-z", "ToggleWrap"),
            ("escape", "CloseEditor"),
        ] {
            let scoped = format!(
                "KeyBinding::new(\"{key}\", {action}, Some(\"Input\"))"
            );
            assert!(
                bindings.contains(&scoped),
                "{key} must only act while the editor owns the keys: {bindings:?}"
            );
        }
        assert!(
            !view.contains("cx.on_action("),
            "actions must be handled on the render root, not globally"
        );

        let render = function_source(&view, "fn render(");
        assert_eq!(
            render.matches(".on_action(").count(),
            4,
            "render must attach exactly four element-level action handlers"
        );
        for handler in ["request_quit", "save_editor", "request_close_editor", "toggle_editor_wrap"] {
            let at = render
                .find(handler)
                .unwrap_or_else(|| panic!("render root must handle {handler:?}"));
            let before = &render[..at];
            assert!(
                before.rfind(".on_action(").is_some_and(|action| at - action < 200),
                "{handler:?} must be wired through .on_action(cx.listener(...)): {render:?}"
            );
        }
    }

    #[test]
    fn old_editor_plumbing_is_gone() {
        let view = production_source("view.rs");
        for banned in [
            "native_editor", "editor_poll", "editor_dirty",
            "poll_editor", "start_editor_poll", "layout_editor",
            "sync_focus", "take_command", "Command::", "queue(",
            "editor_native", "editor_fallback", "NSTextView",
        ] {
            assert!(
                !view.contains(banned),
                "src/view.rs must not contain {banned:?} after the gpui editor refactor"
            );
        }
        let panels = production_source("panels.rs");
        assert!(
            !panels.contains("native_editor") && !panels.contains("Command::"),
            "src/panels.rs must drive the gpui Session directly"
        );
    }

    #[test]
    fn settings_module_and_app_view_field_are_wired() {
        let main = fs::read_to_string(format!("{}/src/main.rs", env!("CARGO_MANIFEST_DIR")))
            .expect("read main.rs");
        assert!(main.contains("mod settings;"), "main.rs must declare mod settings;");

        let view = production_source("view.rs");
        let struct_src = view
            .split("pub struct AppView {")
            .nth(1)
            .expect("AppView struct")
            .split("\n}")
            .next()
            .expect("end of AppView struct");
        assert!(
            ["settings: crate::settings::Settings", "settings: settings::Settings"]
                .iter()
                .any(|field| struct_src.contains(field)),
            "AppView must own settings: crate::settings::Settings: {struct_src:?}"
        );
        let new = function_source(&view, "pub fn new(");
        assert!(
            new.contains("settings:") && new.contains("Settings"),
            "AppView::new must initialise the settings field: {new:?}"
        );
    }

    #[test]
    fn loading_settings_merges_node_types_and_persists_only_changes() {
        let view = production_source("view.rs");
        let apply = function_source(&view, "fn apply_load(");
        assert!(
            apply.contains("settings"),
            "the reload path must load settings: {apply:?}"
        );
        assert!(view.contains("settings::path(&model.root)"), "load must use settings::path(&model.root)");
        assert!(view.contains("settings::parse("), "load must parse settings");
        assert!(
            view.contains("NotFound") || view.contains("\"{}\""),
            "a missing settings file must parse as defaults"
        );
        assert!(view.contains("settings::merge("), "load must merge node types");
        assert!(view.contains("kind_type") && view.contains("model.nodes"), "merge every node.kind_type");
        assert!(
            view.lines().any(|line| line.contains("hide_connectors") && line.contains("hide_evaluation")),
            "loading must apply settings.hide_evaluation to self.hide_connectors"
        );
        assert!(
            view.lines().any(|line| line.contains("group_by_type") && line.contains("settings.group_by_type")),
            "loading must apply settings.group_by_type to self.group_by_type"
        );
        assert!(view.contains("self.settings"), "merged settings must be stored on the view");

        let merge_at = view.find("settings::merge(").expect("settings merge call");
        let write_at = view.find("fs::write(").expect("settings file write");
        let window = &view[merge_at..write_at];
        assert!(
            window.contains("if ") && (window.contains("changed") || window.contains("added")),
            "the settings file must be written only when merge reports a change: {window:?}"
        );
        assert!(view.contains("settings::render("), "rewrite must render settings");
        assert!(view.contains("notice = Some("), "settings I/O errors must become a notice");
        assert!(
            !view.contains(".unwrap(") && !view.contains(".expect(") && !view.contains("panic!"),
            "settings I/O must be best effort, never a panic"
        );
    }

    #[test]
    fn new_applies_settings_before_the_first_render() {
        let view = production_source("view.rs");
        let new = function_source(&view, "pub fn new(");
        let apply = function_source(&view, "fn apply_load(");

        let mut helper: Option<String> = None;
        'functions: for marker in [
            "\nfn ",
            "\npub fn ",
            "\n    fn ",
            "\n    pub fn ",
            "\n    pub(crate) fn ",
        ] {
            let mut offset = 0;
            while let Some(relative) = view[offset..].find(marker) {
                let at = offset + relative + marker.len();
                let rest = &view[at..];
                let Some(paren) = rest.find('(') else { break };
                let name = &rest[..paren];
                let ident = name
                    .chars()
                    .next()
                    .is_some_and(|first| first.is_ascii_alphabetic() || first == '_')
                    && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
                if ident {
                    let call = format!("{name}(");
                    if new.contains(&call) && apply.contains(&call) {
                        let body = function_source(&view, &format!("fn {name}("));
                        if name.contains("settings")
                            || body.contains("settings::")
                            || body.lines().any(|line| {
                                line.contains("settings") && line.contains("hide_evaluation")
                            })
                        {
                            helper = Some(name.to_owned());
                            break 'functions;
                        }
                    }
                }
                offset = at;
            }
        }
        let inline = ["settings::path(", "settings::parse(", "settings::merge("]
            .iter()
            .all(|needle| new.contains(needle));
        assert!(
            helper.is_some() || inline,
            "AppView::new must apply the same settings path as apply_load \
             (shared helper or inline path/parse/merge): {new:?}"
        );

        let model_at = new
            .find("Model::load(")
            .or_else(|| new.find("let (model"))
            .expect("AppView::new must load the model");
        let settings_at = match helper.as_deref() {
            Some(name) => new.find(&format!("{name}(")).expect("shared helper call in new"),
            None => new.find("settings::path(").expect("inline settings load in new"),
        };
        assert!(
            settings_at > model_at,
            "settings must be loaded after Model::load in AppView::new: {new:?}"
        );
        let first_render_at = new.find("rebuild_layout(").or_else(|| {
            [
                new[model_at..].find("Self {").map(|at| model_at + at),
                new.find("return "),
            ]
            .into_iter()
            .flatten()
            .min()
        }).expect("AppView::new must finish with a rebuild or a view literal");
        assert!(
            settings_at < first_render_at,
            "settings must be applied before the first rebuild_layout in AppView::new: {new:?}"
        );

        let loaded = match helper.as_deref() {
            Some(name) => function_source(&view, &format!("fn {name}(")),
            None => new,
        };
        assert!(
            [new, loaded].iter().any(|body| body.contains("settings::merge(")),
            "the initial settings load must merge node colours: {loaded:?}"
        );
        assert!(
            [new, loaded].iter().any(|body| body.lines().any(|line| {
                line.contains("hide_connectors") && line.contains("hide_evaluation")
            })),
            "AppView::new must take hide_connectors from the loaded settings"
        );
        assert!(
            [new, loaded].iter().any(|body| body.lines().any(|line| {
                line.contains("group_by_type") && line.contains("settings.group_by_type")
            })),
            "AppView::new must take group_by_type from the loaded settings (before the first rebuild)"
        );

        let toggle = function_source(&view, "fn toggle_hide_connectors(");
        assert!(
            ["persist_settings(", "save_settings(", "write_settings(", "fs::write("]
                .iter()
                .any(|needle| toggle.contains(needle)),
            "toggling hide connectors must persist the settings: {toggle:?}"
        );
        let persistence = if toggle.contains("persist_settings(") {
            function_source(&view, "fn persist_settings(")
        } else if toggle.contains("save_settings(") {
            function_source(&view, "fn save_settings(")
        } else if toggle.contains("write_settings(") {
            function_source(&view, "fn write_settings(")
        } else {
            toggle
        };
        assert!(
            persistence.lines().any(|line| {
                line.contains("settings::render(") && line.contains("self.settings")
            }),
            "the toggle must persist the merged self.settings, not a fresh default: {persistence:?}"
        );
        assert!(
            !persistence.contains("Settings::default()"),
            "persisting must not replace the merged settings with defaults: {persistence:?}"
        );
    }

    #[test]
    fn toggling_hide_connectors_persists_hide_evaluation_without_unwrap() {
        let view = production_source("view.rs");
        let toggle = function_source(&view, "fn toggle_hide_connectors(");
        assert!(toggle.contains("self.hide_connectors = !self.hide_connectors"), "toggle must flip state");
        let persists = ["fs::write(", "persist_settings(", "save_settings(", "write_settings("]
            .iter()
            .any(|needle| toggle.contains(needle));
        assert!(persists, "the toggle must persist hideEvaluation: {toggle:?}");
        assert!(
            toggle.contains("settings"),
            "persistence must go through the settings API: {toggle:?}"
        );
        assert!(
            !toggle.contains(".unwrap(") && !toggle.contains(".expect("),
            "settings write errors must be tolerated: {toggle:?}"
        );
        assert!(view.contains("self.settings.hide_evaluation"), "update self.settings.hide_evaluation");
        assert!(view.contains("settings::render("), "persist rendered settings");
        assert!(view.contains("notice = Some("), "report settings I/O errors as notices");
    }

    #[test]
    fn settings_menu_has_open_settings_file_button() {
        let panels = production_source("panels.rs");
        let settings = function_source(&panels, "fn render_settings(");
        let id = settings
            .find("\"open-settings-file\"")
            .expect("open-settings-file button inside render_settings");
        let tail = &settings[id..];
        assert!(settings.contains("settings::path("), "render_settings must use settings::path");
        assert!(tail.contains("open_editor("), "the button must open the editor");
        assert!(tail.contains("path"), "open_editor must receive settings::path(...)");
        assert!(tail.contains("settings_open = false"), "opening the file must close the menu");
        assert!(
            tail.contains("exists(") || tail.contains("is_file("),
            "the button must create the settings file if absent"
        );
        assert!(
            ["fs::write(", "write_settings(", "save_settings(", "persist_settings("]
                .iter()
                .any(|needle| tail.contains(needle)),
            "the button must write missing settings before opening: {tail:?}"
        );
        assert!(
            !tail.contains(".unwrap(") && !tail.contains(".expect("),
            "settings file I/O must be best effort: {tail:?}"
        );
    }

    /// The settings dialog's agent command field is owned by AppView: opening
    /// `toggle_settings` creates and prefills a fresh single-line InputState from
    /// `settings.agent` (or surfaces `settings.agent_error`), subscribes to its
    /// InputEvents, and closing drops the state. Enter saves; editing clears the
    /// displayed error.
    ///
    /// Expected AppView API:
    ///   pub(crate) settings_command_input: Option<Entity<InputState>>
    ///   pub(crate) settings_command_error: Option<String>
    ///   pub(crate) fn settings_command_input(&self) -> Option<Entity<InputState>>
    ///   pub(crate) fn settings_command_error(&self) -> Option<String>
    ///   pub(crate) fn save_settings_command(&mut self, cx: &mut Context<Self>) -> Result<(), String>
    ///   fn on_settings_command_input(&mut self, _input: Entity<InputState>, event: &InputEvent, cx: &mut Context<Self>)
    #[test]
    fn settings_command_input_wiring_saves_on_enter_and_clears_error_on_edit() {
        let view = production_source("view.rs");
        let struct_src = view
            .split("pub struct AppView {")
            .nth(1)
            .expect("AppView struct")
            .split("\n}")
            .next()
            .expect("end of AppView struct");
        for field in [
            "settings_command_input: Option<Entity<InputState>>",
            "settings_command_error: Option<String>",
        ] {
            assert!(
                struct_src.contains(field),
                "AppView must own {field:?}: {struct_src:?}"
            );
        }
        let new = function_source(&view, "pub fn new(");
        for needle in [
            "settings_command_input: None",
            "settings_command_error: None",
        ] {
            assert!(
                new.contains(needle),
                "AppView::new must initialize {needle:?}: {new:?}"
            );
        }

        let toggle = function_source(&view, "fn toggle_settings(");
        for needle in [
            "settings_command_input = None",
            "settings_command_error = None",
        ] {
            assert!(
                toggle.contains(needle),
                "closing settings must clear {needle:?}: {toggle:?}"
            );
        }
        let at = view
            .find("settings_command_input = Some(")
            .expect("opening settings must create settings_command_input");
        let fn_start = [
            view[..at].rfind("\n    fn "),
            view[..at].rfind("\n    pub(crate) fn "),
            view[..at].rfind("\n    pub fn "),
        ]
        .into_iter()
        .flatten()
        .max()
        .map(|index| index + 1)
        .expect("a method owning the settings command input creation");
        let rest = &view[fn_start..];
        let fn_end = [
            "\n    fn ",
            "\n    pub(crate) fn ",
            "\n    pub fn ",
            "\nfn ",
            "\npub(crate) fn ",
        ]
        .iter()
        .filter_map(|marker| rest[1..].find(marker).map(|offset| offset + 1))
        .min()
        .unwrap_or(rest.len());
        let creator = &rest[..fn_end];
        assert!(
            creator.contains("InputState::new("),
            "creating the settings command input must build an InputState: {creator:?}"
        );
        for needle in [
            "format_agent_command(",
            "settings.agent",
            "settings.agent_error",
        ] {
            assert!(
                creator.contains(needle) || toggle.contains(needle),
                "settings command prefill/show must contain {needle:?}: creator={creator:?} toggle={toggle:?}"
            );
        }
        assert!(
            creator.contains("cx.subscribe(") || toggle.contains("cx.subscribe("),
            "opening settings must subscribe to the command input's InputEvents: creator={creator:?} toggle={toggle:?}"
        );

        let handler = function_source(&view, "fn on_settings_command_input(");
        for needle in [
            "InputEvent::Change",
            "settings_command_error = None",
            "cx.notify()",
            "InputEvent::PressEnter",
            "save_settings_command(",
        ] {
            assert!(
                handler.contains(needle),
                "on_settings_command_input must handle {needle:?}: {handler:?}"
            );
        }

        let input_accessor = function_source(&view, "fn settings_command_input(");
        for needle in ["Option<Entity<InputState>>", "self.settings_command_input"] {
            assert!(
                input_accessor.contains(needle),
                "settings_command_input accessor must return the field: {input_accessor:?}"
            );
        }
        let error_accessor = function_source(&view, "fn settings_command_error(");
        for needle in ["Option<String>", "self.settings_command_error"] {
            assert!(
                error_accessor.contains(needle),
                "settings_command_error accessor must return the field: {error_accessor:?}"
            );
        }

        let save = function_source(&view, "fn save_settings_command(");
        for needle in [
            "Result<(), String>",
            "parse_agent_command(",
            "set_agent_command(",
            "persist_settings(",
            "settings_command_error",
        ] {
            assert!(
                save.contains(needle),
                "save_settings_command must contain {needle:?}: {save:?}"
            );
        }
        for forbidden in [".unwrap(", ".expect("] {
            assert!(
                !save.contains(forbidden),
                "save_settings_command must surface errors via Result/inline error, not {forbidden:?}: {save:?}"
            );
        }
    }

    /// The toolbar query is a component input: its edits drive the model through an
    /// `InputEvent` subscription, Enter cycles matches and focus/close route through the
    /// input entity rather than the old hand-rolled caret.
    #[test]
    fn search_input_component_wiring() {
        let view = production_source("view.rs");
        let struct_src = view
            .split("pub struct AppView {")
            .nth(1)
            .expect("AppView struct")
            .split("\n}")
            .next()
            .expect("end of AppView struct");
        for field in [
            "search: SearchState",
            "search_input: Entity<InputState>",
            "search_sub: Option<Subscription>",
        ] {
            assert!(struct_src.contains(field), "AppView must own {field:?}");
        }
        let new = function_source(&view, "pub fn new(");
        assert!(
            new.contains("InputState::new(window, cx).placeholder(\"search…\")"),
            "the input entity must be created with the search placeholder: {new:?}"
        );
        let render = function_source(&view, "fn render(");
        assert!(
            render.contains("cx.subscribe(&self.search_input, Self::on_search_input)"),
            "the view must subscribe to the input's InputEvents: {render:?}"
        );
        let on_input = function_source(&view, "fn on_search_input(");
        for needle in [
            "InputEvent::Change",
            "InputEvent::PressEnter",
            ".value()",
            "self.search.query = query",
            "self.search.active = true",
            "cycle_search(",
            "cx.notify()",
        ] {
            assert!(
                on_input.contains(needle),
                "the search input subscriber must do {needle:?}: {on_input:?}"
            );
        }
        let focus = function_source(&view, "fn focus_search(");
        assert!(
            focus.contains("search_input.read(cx).focus_handle(cx)")
                && focus.contains("window.focus("),
            "focus_search must focus the input entity: {focus:?}"
        );
        let close = function_source(&view, "fn close_search(");
        assert!(
            close.contains("self.search.clear()")
                && close.contains("window.blur(cx)")
                && close.contains("set_value(\"\", window, cx)"),
            "closing search must clear the model and blur/sync the input: {close:?}"
        );
        let on_key = function_source(&view, "fn on_key(");
        for old in ["self.search.push(", "self.search.backspace("] {
            assert!(
                !on_key.contains(old),
                "the input owns keystroke editing, so on_key must not call {old}: {on_key:?}"
            );
        }

        let panels = production_source("panels.rs");
        let toolbar = function_source(&panels, "fn render_toolbar(");
        assert!(
            toolbar.contains("TextInput::new(&view.search_input)"),
            "the toolbar must render the component input: {toolbar:?}"
        );
    }

    /// Headless round-trip: typing in the component input reaches `view.search`, Escape
    /// clears it even though the Input context binds Escape to CloseEditor, and the settings
    /// button opens a Dialog whose Escape dismissal writes `settings_open` back.
    #[gpui::test]
    fn component_search_and_settings_behaviour(cx: &mut gpui::TestAppContext) {
        use gpui::test::TestWindowExt;
        use gpui::AppContext as _;
        use std::cell::RefCell;
        use std::rc::Rc;
        use std::time::{SystemTime, UNIX_EPOCH};

        cx.update(|cx| {
            gpui::init(cx);
            crate::theme::install(cx);
        });
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |duration| duration.as_nanos());
        let root =
            std::env::temp_dir().join(format!("deccy-components-{}-{unique}", std::process::id()));
        let _ = fs::create_dir_all(&root);
        let captured = Rc::new(RefCell::new(None));
        let capture = captured.clone();
        let window = cx.add_window(|window, cx| {
            let app: &mut gpui::App = cx;
            let view = app.new(|cx| super::AppView::new(root.clone(), None, window, cx));
            *capture.borrow_mut() = Some(view.clone());
            gpui::component::Root::new(view, window, cx)
        });
        let _ = cx.update_window(window.into(), |_, window, cx| window.render_frame(cx));
        let _ = cx.update_window(window.into(), |_, window, cx| {
            window.press("/", cx);
            window.input("beta", cx);
        });
        let view = captured.borrow().clone().unwrap();
        view.read_with(cx, |view: &super::AppView, app| {
            assert_eq!(view.search.query, "beta", "typing must sync through Change");
            assert_eq!(
                view.search_input.read(app).value().as_ref(),
                "beta",
                "the toolbar input must show the query"
            );
        });
        let _ = cx.update_window(window.into(), |_, window, cx| window.press("escape", cx));
        view.read_with(cx, |view: &super::AppView, app| {
            assert!(view.search.query.is_empty(), "escape must clear the query");
            assert!(!view.search.active, "escape must leave search mode");
            assert!(
                view.search_input.read(app).value().is_empty(),
                "the component input must be cleared too"
            );
        });
        let _ = cx.update_window(window.into(), |_, window, cx| {
            window.click("settings-button", cx);
        });
        view.read_with(cx, |view: &super::AppView, _| {
            assert!(view.settings_open, "the settings button must open the dialog")
        });
        let _ = cx.update_window(window.into(), |_, window, cx| {
            use gpui::component::WindowExt as _;
            assert!(window.has_active_dialog(cx), "the component dialog must be mounted");
            window.render_frame(cx);
            window.press("escape", cx);
        });
        let _ = cx.update_window(window.into(), |_, _, _| {});
        view.read_with(cx, |view: &super::AppView, _| {
            assert!(!view.settings_open, "Escape must close the settings dialog")
        });
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn prose_view_is_cached_by_path_and_source() {
        let view = production_source("view.rs");
        let struct_at = view.find("pub struct AppView {").expect("AppView struct");
        let struct_end = struct_at + view[struct_at..].find("\n}").expect("end of AppView struct");
        let fields = &view[struct_at..struct_end];
        assert!(
            fields.contains("prose_view: Option<ProseView>"),
            "AppView must own the optional ProseView cache: {fields:?}"
        );

        let prose_at = view.find("struct ProseView").expect("ProseView struct");
        let prose_end = prose_at + view[prose_at..].find("\n}").expect("end of ProseView struct");
        let prose_struct = &view[prose_at..prose_end];
        for field in [
            "path: PathBuf",
            "source: String",
            "state: Entity<TextViewState>",
        ] {
            assert!(
                prose_struct.contains(field),
                "ProseView must keep {field:?} for cache invalidation: {prose_struct:?}"
            );
        }

        let new = function_source(&view, "pub fn new(");
        assert!(new.contains("prose_view: None"), "a fresh view has no prose state: {new:?}");
        let clear = function_source(&view, "fn clear_extras(");
        assert!(
            clear.contains("self.prose_view = None"),
            "clear_extras must drop the prose state with the other extras: {clear:?}"
        );

        let refresh = function_source(&view, "pub(crate) fn refresh_extras(");
        assert!(
            refresh.contains("cx"),
            "refresh_extras needs a context to create the TextViewState entity: {refresh:?}"
        );
        assert!(
            !refresh.contains("clear_extras("),
            "refresh_extras must not clear the cached state on every read: {refresh:?}"
        );
        let build_at = refresh
            .find("TextViewState::markdown(")
            .expect("markdown state construction in refresh_extras");
        let before = &refresh[..build_at];
        assert!(
            before.contains("prose_view") && before.contains("path") && before.contains("source"),
            "the markdown state must be built only after comparing path and source: {before:?}"
        );
        assert!(
            before.contains("==") || before.contains("!="),
            "refresh_extras must compare the cached path/source before rebuilding: {before:?}"
        );
        assert_eq!(
            refresh.matches("TextViewState::markdown(").count(),
            1,
            "refresh_extras must have a single rebuild site: {refresh:?}"
        );
        assert!(
            !view.contains("refresh_extras()"),
            "every refresh_extras call site must pass the context: {view:?}"
        );
    }

    /// Headless cache transitions. Source-text gates cannot see whether the entity is actually
    /// reused, so drive `select` / `refresh_extras` against a real store in a test window.
    #[gpui::test]
    fn prose_view_cache_follows_path_source_and_errors(cx: &mut gpui::TestAppContext) {
        use gpui::test::{TestQueryExt, TestWindowExt};
        use gpui::AppContext as _;
        use std::cell::RefCell;
        use std::rc::Rc;

        cx.update(|cx| {
            gpui::init(cx);
            crate::theme::install(cx);
        });
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |duration| duration.as_nanos() as usize);
        let root = std::env::temp_dir()
            .join(format!("deccy-prose-cache-{}-{unique}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join(".deccy/nodes")).expect("nodes dir");
        fs::create_dir_all(root.join(".deccy/rationale")).expect("rationale dir");

        // `deccy`'s graph loader rejects some id shapes; z/y/x are used by the model tests.
        let id = |letter: char| {
            let hash_letter = match letter {
                'a' => 'z',
                'b' => 'y',
                'c' => 'x',
                other => panic!("unmapped fixture node {other}"),
            };
            hash_letter.to_string().repeat(32)
        };
        let node = |letter: char, pointer: &str| {
            format!(
                "{{\n  \"claims\": {{}},\n  \"id\": \"{}\",\n  \"kind\": \"decision\",\n  \"rationale\": \"{pointer}\",\n  \"title\": \"node {letter}\",\n  \"type\": \"text\"\n}}\n",
                id(letter)
            )
        };
        let node_path = |letter: char| {
            root.join(".deccy/nodes")
                .join(format!("{}.json", id(letter)))
        };
        fs::write(node_path('a'), node('a', "rationale/a.md")).expect("node a");
        fs::write(node_path('b'), node('b', "rationale/b.md")).expect("node b");
        fs::write(node_path('c'), node('c', "rationale/c.txt")).expect("node c");
        fs::write(root.join(".deccy/rationale/a.md"), "# same\n")
            .expect("rationale a");
        fs::write(root.join(".deccy/rationale/b.md"), "# same\n")
            .expect("rationale b");
        fs::write(root.join(".deccy/rationale/c.txt"), "# same\n")
            .expect("rationale c");

        let direct = Model::load(&root).expect("direct fixture load");
        assert_eq!(
            direct.nodes.len(),
            3,
            "fixture JSON: {:?}",
            fs::read_to_string(node_path('a')).unwrap()
        );
        let captured = Rc::new(RefCell::new(None));
        let capture = captured.clone();
        let store = root.clone();
        let window = cx.add_window(|window, app| {
            let view = app.new(|cx| super::AppView::new(store, None, window, cx));
            *capture.borrow_mut() = Some(view.clone());
            gpui::component::Root::new(view, window, app)
        });
        let _ = cx.update_window(window.into(), |_, window, app| window.render_frame(app));
        let view = captured.borrow().clone().expect("captured AppView");
        // `Entity::update` takes `&mut App`; no window is needed for these state transitions.

        // State transitions are inlined: a closure holding `cx` would borrow it for the
        // whole test and prevent the read-back assertions.
        macro_rules! select {
            ($letter:expr) => {
                let _ = cx.update_window(window.into(), |_, _, app| {
                    view.update(app, |view, cx| view.select(id($letter), cx));
                });
            };
        }
        macro_rules! refresh {
            () => {
                let _ = cx.update_window(window.into(), |_, _, app| {
                    view.update(app, |view, cx| view.refresh_extras(cx));
                });
            };
        }
        let state = |view: &super::AppView| {
            view.prose_view.as_ref().map(|prose| {
                (
                    prose.path.clone(),
                    prose.source.clone(),
                    prose.state.entity_id(),
                )
            })
        };

        view.read_with(cx, |view: &super::AppView, _| {
            assert!(view.model.is_some(), "test store must load: {:?}", view.error);
            assert!(
                view.model.as_ref().unwrap().nodes.contains_key(&id('a')),
                "node ids: {:?}",
                view.model.as_ref().unwrap().nodes.keys().collect::<Vec<_>>()
            );
        });
        // Same node twice: the parsed entity is reused, not rebuilt.
        select!('a');
        let first = view.read_with(cx, |view: &super::AppView, _| state(view));
        let first = first.expect("markdown rationale must build a cached view");
        assert_eq!(first.0, root.join(".deccy/rationale/a.md"));
        let _ = cx.update_window(window.into(), |_, _, app| {
            view.update(app, |view, _| view.detail_tab = crate::panels::DetailTab::Prose);
        });
        let _ = cx.update_window(window.into(), |_, window, app| window.render_frame(app));
        let markdown_elements = cx
            .update_window(window.into(), |_, window, _| {
                window
                    .elements()
                    .iter()
                    .map(|element| format!("{:?}", element.path()))
                    .collect::<Vec<_>>()
            })
            .expect("update the test window");
        assert!(
            markdown_elements.iter().any(|path| path.contains("prose-scroll")),
            "rendered markdown must keep the prose-scroll identity: {markdown_elements:?}"
        );
        assert!(
            markdown_elements.iter().any(|path| path.contains("edit-rationale")),
            "rendered markdown must keep the edit button: {markdown_elements:?}"
        );
        select!('a');
        let again = view.read_with(cx, |view: &super::AppView, _| state(view));
        assert_eq!(again.as_ref().map(|s| s.2), Some(first.2), "unchanged path/source must reuse the state");

        // Same path with new text: the state must be rebuilt and hold the new source.
        fs::write(root.join(".deccy/rationale/a.md"), "# changed\n")
            .expect("rewrite rationale a");
        refresh!();
        let changed = view
            .read_with(cx, |view: &super::AppView, _| state(view))
            .expect("source change must keep a prose view");
        assert_ne!(changed.2, first.2, "new source text must rebuild the state");
        assert_eq!(changed.1, "# changed\n");

        // Different path with identical text: the path is part of the cache key.
        select!('b');
        let other = view
            .read_with(cx, |view: &super::AppView, _| state(view))
            .expect("switching to another markdown node");
        assert_eq!(other.1, first.1, "fixture has identical text");
        assert_ne!(other.0, changed.0);
        assert_ne!(other.2, changed.2, "new path must rebuild even with identical text");

        // A plain-text node clears the parsed state but keeps the source readable.
        select!('c');
        view.read_with(cx, |view: &super::AppView, _| {
            assert!(state(view).is_none(), "plain path must not keep a markdown state");
            assert_eq!(view.prose.as_deref(), Some("# same\n"));
        });
        let _ = cx.update_window(window.into(), |_, window, app| window.render_frame(app));
        let plain_elements = cx
            .update_window(window.into(), |_, window, _| {
                window
                    .elements()
                    .iter()
                    .map(|element| format!("{:?}", element.path()))
                    .collect::<Vec<_>>()
            })
            .expect("update the test window");
        assert!(
            plain_elements.iter().any(|path| path.contains("prose-scroll"))
                && plain_elements.iter().any(|path| path.contains("edit-rationale")),
            "plain rationale must keep the same scroll/edit identities: {plain_elements:?}"
        );

        // Read error clears the state; fixing the file and reloading rebuilds it.
        fs::remove_file(root.join(".deccy/rationale/b.md")).expect("remove rationale b");
        select!('b');
        view.read_with(cx, |view: &super::AppView, _| {
            assert!(state(view).is_none(), "unreadable rationale must clear the markdown state");
            assert!(view.prose_error.is_some(), "unreadable rationale must report an error");
        });
        fs::write(root.join(".deccy/rationale/b.md"), "# back\n").expect("restore b");
        refresh!();
        let recovered = view
            .read_with(cx, |view: &super::AppView, _| state(view))
            .expect("restored rationale must rebuild");
        assert_eq!(recovered.1, "# back\n");
        view.read_with(cx, |view: &super::AppView, _| {
            assert!(view.prose_error.is_none(), "success must clear the read error");
        });

        // Clearing the selection drops every prose field, including the cached entity.
        let _ = cx.update_window(window.into(), |_, _, app| {
            view.update(app, |view, _| view.clear_extras());
        });
        view.read_with(cx, |view: &super::AppView, _| {
            assert!(state(view).is_none(), "clearing extras must drop the cache");
            assert!(view.prose.is_none() && view.prose_error.is_none());
        });

        let _ = fs::remove_dir_all(&root);
    }

    /// Rendered element paths and bounds in the test window. `window.elements()` is the
    /// only headless API that reports ids from the real AppView tree; these gates use it
    /// instead of trusting source needles for layout.
    fn rendered_stage2(cx: &mut gpui::VisualTestContext) -> Vec<(String, gpui::Bounds<gpui::Pixels>)> {
        use gpui::test::TestQueryExt as _;
        cx.update(|window, _| {
            window
                .elements()
                .iter()
                .map(|element| (format!("{:?}", element.path()), element.bounds()))
                .collect()
        })
    }

    fn stage2_bounds(
        cx: &mut gpui::VisualTestContext,
        needle: &str,
    ) -> gpui::Bounds<gpui::Pixels> {
        rendered_stage2(cx)
            .into_iter()
            .find(|(path, _)| path.contains(needle))
            .map(|(_, bounds)| bounds)
            .unwrap_or_else(|| panic!("no rendered element containing {needle:?}"))
    }

    fn shell_handle_bounds(cx: &mut gpui::VisualTestContext) -> gpui::Bounds<gpui::Pixels> {
        rendered_stage2(cx)
            .into_iter()
            .find(|(path, _)| {
                path.contains("Name(\"shell\")")
                    && path.contains("NamedInteger(\"resizable-handle\", 0)")
                    && !path.contains("Name(\"panes\")")
            })
            .map(|(_, bounds)| bounds)
            .expect("the shell group must paint a drawer handle")
    }

    fn draw_stage2(cx: &mut gpui::VisualTestContext, frames: usize) {
        for _ in 0..frames {
            cx.update(|window, cx| window.draw(cx).clear(cx));
        }
    }

    fn stage2_pane_size(
        cx: &mut gpui::VisualTestContext,
        view: &gpui::Entity<super::AppView>,
    ) -> (f32, f32) {
        cx.update(|window, app| {
            view.read_with(app, |view: &super::AppView, _| view.pane_size(window, app))
        })
    }

    /// The graph underlay's measured bounds (captured on prepaint into
    /// `graph_pane_bounds`); the plain graph div never registers in
    /// `window.elements()`, so this field is the painted-bounds probe.
    fn stage2_graph_bounds(
        cx: &mut gpui::VisualTestContext,
        view: &gpui::Entity<super::AppView>,
    ) -> gpui::Bounds<gpui::Pixels> {
        view.read_with(cx, |view: &super::AppView, _| view.graph_pane_bounds)
            .expect("the graph pane must have measured itself on prepaint")
    }

    fn stage2_state(
        cx: &mut gpui::VisualTestContext,
        view: &gpui::Entity<super::AppView>,
    ) -> (Vec<f32>, Vec<f32>) {
        let panes = view.read_with(cx, |view: &super::AppView, app| {
            view.panes.read(app).sizes().iter().map(|size| size.as_f32()).collect()
        });
        let shell = view.read_with(cx, |view: &super::AppView, app| {
            view.shell.read(app).sizes().iter().map(|size| size.as_f32()).collect()
        });
        (panes, shell)
    }

    /// Drag the shell's drawer handle upward by `dy` in one update, as the library's own
    /// drag tests do (simulate_* paints between events and hides stale listener state).
    fn drag_drawer_handle(cx: &mut gpui::VisualTestContext, dy: f32) {
        let handle = shell_handle_bounds(cx);
        let y = handle.origin.y.as_f32() + handle.size.height.as_f32() / 2.;
        cx.update(|window, cx| {
            use gpui::InputEvent as _;
            window.dispatch_event(
                gpui::MouseDownEvent {
                    position: gpui::point(gpui::px(900.), gpui::px(y - 2.)),
                    button: gpui::MouseButton::Left,
                    click_count: 1,
                    ..Default::default()
                }
                .to_platform_input(),
                cx,
            );
            for offset in [dy / 3., dy] {
                window.dispatch_event(
                    gpui::MouseMoveEvent {
                        position: gpui::point(gpui::px(900.), gpui::px(y - offset)),
                        pressed_button: Some(gpui::MouseButton::Left),
                        ..Default::default()
                    }
                    .to_platform_input(),
                    cx,
                );
            }
            window.dispatch_event(
                gpui::MouseUpEvent {
                    position: gpui::point(gpui::px(900.), gpui::px(y - dy)),
                    button: gpui::MouseButton::Left,
                    click_count: 1,
                    ..Default::default()
                }
                .to_platform_input(),
                cx,
            );
        });
        draw_stage2(cx, 3);
    }

    macro_rules! stage2_window {
        ($cx:expr, $store:expr) => {{
            use gpui::AppContext as _;
            use std::cell::RefCell;
            use std::rc::Rc;
            let root = $store.root.clone();
            let captured = Rc::new(RefCell::new(None));
            let capture = captured.clone();
            let (_, cx) = $cx.add_window_view(move |window, cx| {
                let view = cx.new(|cx| super::AppView::new(root, None, window, cx));
                *capture.borrow_mut() = Some(view.clone());
                gpui::component::Root::new(view, window, cx)
            });
            let view = captured.borrow().clone().expect("capture AppView");
            (view, cx)
        }};
    }

    fn init_stage2(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            gpui::init(cx);
            crate::theme::install(cx);
        });
    }

    /// The drawer is one resizable panel: no second branch may mount a shadow copy.
    /// A source gate alone can be satisfied by dead code, so check the painted tree too.
    #[gpui::test]
    fn stage2_only_one_drawer_is_mounted(cx: &mut gpui::TestAppContext) {
        init_stage2(cx);
        let store = Store::new();
        let (view, mut cx) = stage2_window!(cx, store);
        draw_stage2(&mut cx, 2);
        fn drawer_paths(cx: &mut gpui::VisualTestContext) -> Vec<String> {
            rendered_stage2(cx)
                .into_iter()
                .map(|(path, _)| path)
                .filter(|path| path.contains("Name(\"drawer\")"))
                .collect()
        }
        assert!(
            drawer_paths(&mut cx).is_empty(),
            "a closed drawer must not mount any drawer element"
        );
        view.update(cx, |view, cx| {
            view.drawer_open = true;
            cx.notify();
        });
        draw_stage2(&mut cx, 3);
        let painted = drawer_paths(&mut cx);
        assert!(!painted.is_empty(), "an open drawer must paint");
        for path in painted {
            assert!(
                path.contains("Name(\"shell\")")
                    && path.contains("NamedInteger(\"resizable-panel\", 1)"),
                "the drawer may only be mounted by the shell's second panel: {path}"
            );
        }
    }

    /// Opening the drawer must keep the resizable state and the painted geometry in sync.
    /// State that sums past the container makes `pane_size` fit the graph against a pane
    /// the user cannot see, and makes the next drag start from the wrong size.
    #[gpui::test]
    fn stage2_opening_the_drawer_keeps_the_measured_pane_geometry(
        cx: &mut gpui::TestAppContext,
    ) {
        init_stage2(cx);
        let store = Store::new();
        let id = "z".repeat(32);
        fs::write(
            store.root.join(".deccy/nodes").join(format!("{id}.json")),
            format!(
                "{{\"claims\":{{}},\"id\":\"{id}\",\"kind\":\"decision\",\"rationale\":null,\"title\":\"A\",\"type\":\"text\"}}\n"
            ),
        )
        .expect("write fixture node");
        let (view, mut cx) = stage2_window!(cx, store);
        // Stage C: the "panes" group only paints its handles when the rail panel
        // is visible, so select the fixture node first (as in the first-fit test).
        view.update(cx, |view, cx| {
            view.select(id.clone(), cx);
            cx.notify();
        });
        draw_stage2(&mut cx, 2);

        // Stage C: pane_size reports the graph underlay, which fills the whole
        // flex_1 wrapper -- full window width, toolbar-to-statusbar height --
        // whether or not the overlay panels/drawer are shown.
        let graph = stage2_graph_bounds(&mut cx, &view);
        let viewport = cx.update(|window, _| window.viewport_size());
        let graph_h = viewport.height.as_f32() - crate::theme::TOOLBAR_H - crate::theme::STATUS_H;
        assert!((graph.size.width.as_f32() - viewport.width.as_f32()).abs() <= 1., "closed shell: the graph underlay must paint the full window width: {graph:?}");
        assert!((graph.size.height.as_f32() - graph_h).abs() <= 1., "closed shell: the graph underlay must paint toolbar-to-statusbar height {graph_h}: {graph:?}");
        assert_eq!(stage2_pane_size(&mut cx, &view), (graph.size.width.as_f32(), graph.size.height.as_f32()), "pane_size must report the measured graph underlay, not the overlay centre slot");

        view.update(cx, |view, cx| {
            view.drawer_open = true;
            cx.notify();
        });
        draw_stage2(&mut cx, 4);

        let (_, shell) = stage2_state(&mut cx, &view);
        assert_eq!(shell.len(), 2);
        assert_eq!(shell[1], crate::theme::DRAWER_H, "state keeps the initial drawer height");
        let handle = shell_handle_bounds(&mut cx);
        // Opening the drawer shrinks the overlay centre slot (the "panes"
        // group now shares the shell with the drawer) but not the graph
        // underlay behind it: pane_size must still describe the graph.
        let graph = stage2_graph_bounds(&mut cx, &view);
        assert_eq!(
            stage2_pane_size(&mut cx, &view),
            (graph.size.width.as_f32(), graph.size.height.as_f32()),
            "pane_size must describe the painted graph underlay, not the shrunk overlay centre"
        );
        assert!(
            (graph.size.height.as_f32() - graph_h).abs() <= 1.,
            "opening the drawer must not shrink the graph underlay height: {graph:?} vs {graph_h}"
        );
        let overlay_h = stage2_bounds(&mut cx, "Name(\"panes\")").size.height.as_f32();
        assert!(
            overlay_h < graph_h - 100.,
            "premise: opening the drawer does shrink the overlay centre slot the graph hides behind: overlay={overlay_h} graph={graph_h}"
        );
        let viewport = cx.update(|window, _| window.viewport_size());
        let painted_height =
            viewport.height.as_f32() - crate::theme::STATUS_H - handle.origin.y.as_f32();
        assert!(
            (painted_height - crate::theme::DRAWER_H).abs() <= 4.,
            "the painted drawer must be DRAWER_H tall: got {painted_height}, state {:?}",
            shell
        );
    }

    /// A 60px drag of the shell handle must add ~60px to the drawer, including on the
    /// first drag after opening it.
    #[gpui::test]
    fn stage2_first_drawer_drag_tracks_the_pointer(cx: &mut gpui::TestAppContext) {
        init_stage2(cx);
        let store = Store::new();
        let (view, mut cx) = stage2_window!(cx, store);
        draw_stage2(&mut cx, 2);
        view.update(cx, |view, cx| {
            view.drawer_open = true;
            cx.notify();
        });
        draw_stage2(&mut cx, 3);
        let before = stage2_state(&mut cx, &view).1[1];
        let top_before = shell_handle_bounds(&mut cx).origin.y.as_f32();

        drag_drawer_handle(&mut cx, 60.);

        let after = stage2_state(&mut cx, &view).1[1];
        let top_after = shell_handle_bounds(&mut cx).origin.y.as_f32();
        assert!(
            (top_before - top_after - 60.).abs() <= 4.,
            "the painted divider must follow the pointer: {top_before} -> {top_after}"
        );
        assert!(
            (after - before - 60.).abs() <= 6.,
            "the measured drawer size must follow the pointer: {before} -> {after}"
        );
    }

    /// Resizing a pane keeps the graph where the user left it. Only `f`, a load and a layout
    /// change may fit the viewport; a handle drag must not recentre or rescale the graph.
    #[gpui::test]
    fn resizing_a_pane_keeps_the_graph_viewport(cx: &mut gpui::TestAppContext) {
        init_stage2(cx);
        let store = Store::new();
        let id = "z".repeat(32);
        fs::write(
            store.root.join(".deccy/nodes").join(format!("{id}.json")),
            format!(
                "{{\"claims\":{{}},\"id\":\"{id}\",\"kind\":\"decision\",\"rationale\":null,\"title\":\"A\",\"type\":\"text\"}}\n"
            ),
        )
        .expect("write fixture node");
        let (view, mut cx) = stage2_window!(cx, store);
        // Stage C: select the fixture node so the rail is painted and its
        // resize (below) acts on a visible panel.
        view.update(cx, |view, cx| {
            view.select(id.clone(), cx);
            cx.notify();
        });
        draw_stage2(&mut cx, 3);

        // A zoom/pan the user produced, not a fit.
        let viewport = crate::graph_pane::Viewport { pan: (123., -45.), zoom: 1.75 };
        view.update(cx, |view, cx| {
            view.viewport = viewport;
            cx.notify();
        });
        draw_stage2(&mut cx, 1);
        let width_before = stage2_state(&mut cx, &view).0[0];

        // 1. A real gesture on the shell's drawer handle.
        view.update(cx, |view, cx| {
            view.drawer_open = true;
            cx.notify();
        });
        draw_stage2(&mut cx, 3);
        drag_drawer_handle(&mut cx, 60.);
        let drawer_after = stage2_state(&mut cx, &view).1[1];
        assert!(drawer_after > 0., "the drawer drag must have resized the shell");

        // 2. A rail resize through the group's own state (the drag path's effect).
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.panes.update(cx, |state, cx| {
                    let target = gpui::px(state.sizes()[1].as_f32() + 40.);
                    state.resize_panel(1, target, window, cx);
                });
                cx.notify();
            });
        });
        draw_stage2(&mut cx, 2);
        let width_after = stage2_state(&mut cx, &view).0[0];
        assert!(
            (width_after - width_before).abs() > 10.,
            "the rail resize must have changed the centre overlay slot width: {width_before} -> {width_after}"
        );

        let kept = view.read_with(cx, |view: &super::AppView, _| view.viewport);
        assert_eq!(
            (kept.pan, kept.zoom),
            (viewport.pan, viewport.zoom),
            "resizing must not refit the graph"
        );
    }

    /// Nothing in `render` may re-fit on a resize: the refit only belongs to loads, `f` and
    /// layout changes, so no `on_resize` handler and no `refit_after_resize` helper survive.
    #[test]
    fn render_does_not_refit_when_a_pane_resizes() {
        let view = production_source("view.rs");
        assert!(
            !view.contains("refit_after_resize"),
            "the resize refit helper must stay deleted"
        );
        let render = brace_block(&view, "fn render(");
        assert!(
            !render.contains("on_resize("),
            "a resizable group must not refit the graph on resize: {render:?}"
        );
    }

    /// Closing and reopening keeps the height the user dragged to.
    #[gpui::test]
    fn stage2_reopening_restores_the_dragged_drawer_height(cx: &mut gpui::TestAppContext) {
        init_stage2(cx);
        let store = Store::new();
        let (view, mut cx) = stage2_window!(cx, store);
        draw_stage2(&mut cx, 2);
        view.update(cx, |view, cx| {
            view.drawer_open = true;
            cx.notify();
        });
        draw_stage2(&mut cx, 3);
        drag_drawer_handle(&mut cx, 60.);
        let dragged = stage2_state(&mut cx, &view).1[1];
        let top = shell_handle_bounds(&mut cx).origin.y.as_f32();

        view.update(cx, |view, cx| {
            view.drawer_open = false;
            cx.notify();
        });
        draw_stage2(&mut cx, 3);
        assert_eq!(stage2_state(&mut cx, &view).1[1], 0., "closed drawer measures zero");
        view.update(cx, |view, cx| {
            view.drawer_open = true;
            cx.notify();
        });
        draw_stage2(&mut cx, 3);
        assert_eq!(
            stage2_state(&mut cx, &view).1[1], dragged,
            "reopening must restore the dragged height"
        );
        assert!(
            (shell_handle_bounds(&mut cx).origin.y.as_f32() - top).abs() <= 4.,
            "reopening must restore the painted divider too"
        );
    }

    /// The PTY grid is measured from the terminal body, so a drawer drag must reflow it,
    /// and the deferred resize must settle instead of notifying forever.
    #[gpui::test]
    fn stage2_terminal_grid_follows_the_drawer(cx: &mut gpui::TestAppContext) {
        init_stage2(cx);
        let store = Store::new();
        let (view, mut cx) = stage2_window!(cx, store);
        draw_stage2(&mut cx, 2);
        view.update(cx, |view, cx| {
            view.drawer_tab = crate::panels::DrawerTab::Terminal;
            view.drawer_open = true;
            cx.notify();
        });
        draw_stage2(&mut cx, 4);
        let before = view.read_with(cx, |view: &super::AppView, _| view.terminal_size);
        assert!(before.is_some_and(|size| size.rows > 0 && size.cols > 0));

        drag_drawer_handle(&mut cx, 60.);
        let after = view.read_with(cx, |view: &super::AppView, _| view.terminal_size);
        assert!(
            after.is_some_and(|size| size.rows > before.unwrap().rows + 2),
            "a taller terminal body must reflow to more rows: {before:?} -> {after:?}"
        );
        draw_stage2(&mut cx, 3);
        assert_eq!(
            view.read_with(cx, |view: &super::AppView, _| view.terminal_size),
            after,
            "the deferred resize must dedupe once the bounds stop changing"
        );
    }

    /// The first fit runs after the graph's first prepaint and must use the measured
    /// graph-underlay width/height (Stage C: full width, not the centre slot
    /// beside the rail).
    #[gpui::test]
    fn stage2_first_fit_uses_the_measured_panes(cx: &mut gpui::TestAppContext) {
        init_stage2(cx);
        let store = Store::new();
        let id = "z".repeat(32);
        fs::write(
            store.root.join(".deccy/nodes").join(format!("{id}.json")),
            format!(
                "{{\"claims\":{{}},\"id\":\"{id}\",\"kind\":\"decision\",\"rationale\":null,\"title\":\"A\",\"type\":\"text\"}}\n"
            ),
        )
        .expect("write fixture node");
        // Stage C adjudication: at mount the app starts unselected, so the first
        // fit correctly frames the then-painted full-width centre (hidden rail);
        // selecting a card later resizes the centre but, like any pane resize,
        // deliberately does not refit. To exercise the first fit against the
        // measured rail panes, select before the first frame (the fallback
        // test's mount pattern) instead of after it.
        let root = store.root.clone();
        let captured = std::rc::Rc::new(std::cell::RefCell::new(None));
        let capture = captured.clone();
        let fixture_id = id.clone();
        let (_, mut cx) = cx.add_window_view(move |window, cx| {
            use gpui::AppContext as _;
            let app: &mut gpui::App = cx;
            let view = app.new(|cx| super::AppView::new(root, None, window, cx));
            view.update(app, |view, _| {
                view.selected = Some(fixture_id);
            });
            capture.replace(Some(view.clone()));
            gpui::component::Root::new(view, window, cx)
        });
        let view = captured.borrow().clone().expect("capture AppView");
        draw_stage2(&mut cx, 4);

        view.read_with(cx, |view: &super::AppView, _| {
            assert!(view.model.is_some(), "fixture must load: {:?}", view.error);
            assert!(!view.fit_pending, "the deferred first fit must complete");
        });
        let (panes, _) = stage2_state(&mut cx, &view);
        let measured = stage2_pane_size(&mut cx, &view);
        let graph = stage2_graph_bounds(&mut cx, &view);
        let viewport = cx.update(|window, _| window.viewport_size());
        assert_eq!(measured, (graph.size.width.as_f32(), graph.size.height.as_f32()), "pane_size must use the measured graph underlay");
        assert!(
            (measured.0 - viewport.width.as_f32()).abs() <= 1.,
            "Stage C: even with the rail open, pane_size must report the full graph width: {measured:?} vs viewport {viewport:?}"
        );
        assert!(panes[0] < measured.0 - 100., "premise: the centre overlay slot beside the rail is narrower than the graph: {panes:?}");
        let fitted = view.read_with(cx, |view: &super::AppView, _| {
            let layout = view.layout.as_ref().expect("fixture layout");
            crate::graph_pane::Viewport::fit(&layout.bounds, measured, &layout.zoom_to_fit)
                == view.viewport
        });
        assert!(fitted, "viewport must be fitted against the measured graph pane: {measured:?}");
    }

    /// Fit-to-pane must not be capped: an empty graph has a 1x1 world bounds, so the
    /// first fit needs a zoom far above the old 2.5 ceiling.
    #[gpui::test]
    fn stage2_first_fit_is_not_capped_at_the_old_zoom_ceiling(cx: &mut gpui::TestAppContext) {
        init_stage2(cx);
        let store = Store::new();
        let (view, mut cx) = stage2_window!(cx, store);
        draw_stage2(&mut cx, 4);
        let measured = stage2_pane_size(&mut cx, &view);
        let (bounds, zoom, pending) = view.read_with(cx, |view: &super::AppView, _| {
            (
                view.layout.as_ref().map(|layout| layout.bounds),
                view.viewport.zoom,
                view.fit_pending,
            )
        });
        let bounds = bounds.expect("an empty store still projects a layout");
        assert!(!pending, "the deferred first fit must complete");
        let raw = (measured.0 / bounds.w.max(f32::EPSILON))
            .min(measured.1 / bounds.h.max(f32::EPSILON));
        assert!(
            raw > 2.5,
            "fixture must require zoom above the old ceiling: raw={raw} pane={measured:?} bounds={bounds:?}"
        );
        assert!(
            (zoom - raw).abs() <= raw * 1e-4 + 1e-4,
            "the first fit must use the raw ratio, got {zoom} expected {raw}"
        );
    }

    /// `f` after opening the drawer must centre against the painted graph
    /// underlay (Stage C), not against the drawer-shrunk overlay centre.
    #[gpui::test]
    fn stage2_refit_after_drawer_toggle_uses_the_painted_pane(
        cx: &mut gpui::TestAppContext,
    ) {
        use gpui::test::TestWindowExt as _;
        init_stage2(cx);
        let store = Store::new();
        let id = "z".repeat(32);
        fs::write(
            store.root.join(".deccy/nodes").join(format!("{id}.json")),
            format!(
                "{{\"claims\":{{}},\"id\":\"{id}\",\"kind\":\"decision\",\"rationale\":null,\"title\":\"A\",\"type\":\"text\"}}\n"
            ),
        )
        .expect("write fixture node");
        let (view, mut cx) = stage2_window!(cx, store);
        // Stage C: the "panes" group only paints when the rail panel is visible,
        // so select the fixture node before measuring it (as in the first-fit test).
        view.update(cx, |view, cx| {
            view.select(id.clone(), cx);
            cx.notify();
        });
        draw_stage2(&mut cx, 3);
        view.update(cx, |view, cx| {
            view.drawer_open = true;
            cx.notify();
        });
        draw_stage2(&mut cx, 3);
        let graph = stage2_graph_bounds(&mut cx, &view);
        let viewport = cx.update(|window, _| window.viewport_size());
        assert!(
            (graph.size.width.as_f32() - viewport.width.as_f32()).abs() <= 1.,
            "premise: the graph underlay paints the full width even with the drawer open: {graph:?}"
        );
        let painted = (graph.size.width.as_f32(), graph.size.height.as_f32());
        cx.update(|window, cx| window.press("f", cx));
        draw_stage2(&mut cx, 2);
        let fitted = view.read_with(cx, |view: &super::AppView, _| {
            let layout = view.layout.as_ref().expect("fixture layout");
            crate::graph_pane::Viewport::fit(&layout.bounds, painted, &layout.zoom_to_fit)
                == view.viewport
        });
        assert!(fitted, "fit after toggle must use the painted graph pane {painted:?}");
    }

    /// `pane_size` can be called by `Enter`/`f` before the first prepaint; its fallback
    /// (Stage C) must describe the full graph underlay about to be drawn, not a
    /// centre slot narrowed by any panel.
    #[gpui::test]
    fn stage2_pane_size_fallback_is_the_full_graph_area(cx: &mut gpui::TestAppContext) {
        use gpui::AppContext as _;
        init_stage2(cx);
        let store = Store::new();
        let fixture_id = "z".repeat(32);
        fs::write(
            store.root.join(".deccy/nodes").join(format!("{fixture_id}.json")),
            format!(
                "{{\"claims\":{{}},\"id\":\"{fixture_id}\",\"kind\":\"decision\",\"rationale\":null,\"title\":\"A\",\"type\":\"text\"}}\n"
            ),
        )
        .expect("write fixture node");
        let root = store.root.clone();
        let captured = std::rc::Rc::new(std::cell::RefCell::new(None));
        let fallback = std::rc::Rc::new(std::cell::RefCell::new(None));
        let capture_fallback = &fallback;
        let capture = captured.clone();
        let (_, mut cx) = cx.add_window_view(move |window, cx| {
            let app: &mut gpui::App = cx;
            let view = app.new(|cx| super::AppView::new(root, None, window, cx));
            // Stage C: the rail paints only with a selection; select before
            // measuring so the fallback describes the rail about to be drawn.
            view.update(app, |view, _| {
                view.selected = Some("z".repeat(32));
            });
            *capture_fallback.borrow_mut() = Some((
                view.read_with(app, |view: &super::AppView, _| {
                    view.pane_size(window, app)
                }),
                window.viewport_size().width.as_f32(),
                window.viewport_size().height.as_f32(),
            ));
            capture.replace(Some(view.clone()));
            gpui::component::Root::new(view, window, cx)
        });
        let view = captured.borrow().clone().expect("capture AppView");
        let (before_first_paint, viewport_w, viewport_h) =
            fallback.borrow().expect("measure before the first prepaint");
        let expected = (
            viewport_w,
            viewport_h - crate::theme::TOOLBAR_H - crate::theme::STATUS_H,
        );
        assert_eq!(
            before_first_paint, expected,
            "the pre-measurement fallback must be the full graph area (even with a selection pending)"
        );
        draw_stage2(&mut cx, 3);
        let settled = stage2_pane_size(&mut cx, &view);
        assert_eq!(
            before_first_paint, settled,
            "pre-first-prepaint geometry must not disagree with the painted graph underlay"
        );
    }


    fn stage3_button_source<'a>(scope: &'a str, id: &str) -> &'a str {
        let needle = format!("Button::new({id})");
        let start = scope
            .find(&needle)
            .unwrap_or_else(|| panic!("missing control {id} in render: {scope:?}"));
        let after = start + needle.len();
        let end = [
            scope[after..].find("Button::new("),
            scope[after..].find(".child("),
        ]
        .into_iter()
        .flatten()
        .map(|offset| after + offset)
        .min()
        .unwrap_or(scope.len());
        &scope[start..end]
    }

    fn stage3_call<'a>(source: &'a str, marker: &str) -> Option<&'a str> {
        let at = source.find(marker)?;
        Some(call_source(source, at))
    }

    fn stage3_tooltip_calls(button: &str) -> Vec<&str> {
        let mut found = Vec::new();
        for marker in [".tooltip_with_action(", ".tooltip("] {
            let mut rest = button;
            while let Some(at) = rest.find(marker) {
                let call = stage3_call(rest, marker)
                    .unwrap_or_else(|| panic!("unclosed {marker} in {button:?}"));
                found.push((at, call));
                rest = &rest[at + call.len()..];
            }
        }
        found.sort_by_key(|(at, _)| *at);
        found.into_iter().map(|(_, call)| call).collect()
    }

    /// The status-bar drawer toggle is a component Button, so its affordance must be
    /// the tooltip builder rather than a hand-rolled hover style.
    #[test]
    fn stage3_drawer_toggle_tooltip_names_the_action() {
        let view = production_source("view.rs");
        let render = function_source(&view, "fn render(");
        let button = stage3_button_source(render, "\"drawer-toggle\"");
        let calls = stage3_tooltip_calls(button);
        assert_eq!(
            calls.len(),
            1,
            "drawer-toggle must have exactly one tooltip builder: {button:?}"
        );
        let tooltip = calls[0];
        let arg = tooltip
            .find('(')
            .map(|open| tooltip[open + 1..tooltip.len() - 1].trim())
            .unwrap_or("");
        assert!(
            arg.starts_with('\"') && arg.len() > 2,
            "drawer-toggle tooltip must be a non-empty string: {tooltip:?}"
        );
        assert!(
            tooltip.to_lowercase().contains("drawer"),
            "drawer-toggle tooltip must name the drawer action: {tooltip:?}"
        );
        let label = stage3_call(button, ".label(")
            .expect("drawer-toggle must keep its visible label");
        let label_arg = label
            .find('(')
            .map(|open| label[open + 1..label.len() - 1].trim())
            .unwrap_or("");
        assert!(
            !label_arg.is_empty(),
            "the visible label must not be deleted or empty: {label:?}"
        );
        assert!(
            !label.contains("⌘") && !label.to_lowercase().contains("esc"),
            "the visible label must not duplicate a shortcut chip: {label:?}"
        );
    }

    /// Tooltips must not promise a key that does something else: check the prose against
    /// the real `on_key` arms, the `intent` table and the registered Input actions.
    #[test]
    fn stage3_tooltips_match_the_real_key_handlers() {
        let view = production_source("view.rs");
        let panels = production_source("panels.rs");
        let toolbar = function_source(&panels, "fn render_toolbar(");
        let details = function_source(&panels, "fn render_details(");
        let new = function_source(&view, "pub fn new(");
        let on_key = function_source(&view, "fn on_key(");
        let intent = function_source(&view, "pub fn intent(");

        let settings = stage3_button_source(toolbar, "\"settings-button\"");
        assert!(
            stage3_tooltip_calls(settings)[0].contains("⌘,"),
            "the settings tooltip must name the key ⌘,: {settings:?}"
        );
        let comma = on_key
            .find("key == \",\"")
            .expect("the platform-comma arm in on_key");
        assert!(
            on_key[comma..comma + 240].contains("toggle_settings("),
            "⌘, must really toggle settings: {:?}",
            &on_key[comma..comma + 240]
        );

        let reload = stage3_button_source(toolbar, "\"reload\"");
        assert!(
            stage3_tooltip_calls(reload)[0].contains("(r)"),
            "the reload tooltip must name r: {reload:?}"
        );
        assert!(
            intent.contains("\"r\" => Some(Intent::Reload)")
                && on_key.contains("Intent::Reload => self.reload(cx)"),
            "r must really reload the store"
        );

        let copy = stage3_button_source(details, "\"copy-id\"");
        assert!(
            stage3_tooltip_calls(copy)[0].contains("⌘c"),
            "the copy tooltip must name ⌘c: {copy:?}"
        );
        assert!(
            intent.contains("\"c\" => Some(Intent::Copy)")
                && on_key.contains("Intent::Copy =>"),
            "⌘c must really copy the id"
        );
        let copy_arm = on_key.find("Intent::Copy =>").expect("copy arm");
        assert!(
            on_key[copy_arm..copy_arm + 160].contains("self.copy_id("),
            "the copy arm must call copy_id"
        );

        for binding in [
            "KeyBinding::new(\"cmd-s\", SaveEditor, Some(\"Input\"))",
            "KeyBinding::new(\"escape\", CloseEditor, Some(\"Input\"))",
            "KeyBinding::new(\"alt-z\", ToggleWrap, Some(\"Input\"))",
        ] {
            assert!(
                new.contains(binding),
                "the editor keybinding {binding:?} must stay registered"
            );
        }
        let editor_at = on_key
            .find("if self.editor.is_some() && !self.terminal_focused")
            .expect("editor branch of on_key");
        let editor_branch = &on_key[editor_at..];
        let editor_branch = &editor_branch[..editor_branch.find("if self.terminal_focused").unwrap_or(editor_branch.len())];
        assert!(
            editor_branch.contains("\"s\" if modifiers.platform")
                && editor_branch.contains("self.save_editor(cx)")
                && editor_branch.contains("\"escape\" => self.request_close_editor(cx)")
                && editor_branch.contains("self.toggle_editor_wrap(window, cx)"),
            "the editor shortcuts promised by tooltips must reach their handlers: {editor_branch:?}"
        );
    }

    /// The card menu calls `centre_on` directly, so the extracted method must keep
    /// the rect lookup / notify that `Intent::Enter` used to do inline, while Enter
    /// keeps its search handback and no-selection no-op.
    #[test]
    fn stage4_enter_keeps_its_guard_when_centring_is_extracted() {
        let source = fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/src/view.rs"
        ))
        .expect("read view source");
        let cut = source
            .find("\n#[cfg(test)]\nmod tests {")
            .expect("start of test module");
        let production = &source[..cut];
        let enter = brace_block(production, "Intent::Enter => {");
        assert!(
            enter.contains("if self.search.active"),
            "Enter must still hand search activation to the focused input: {enter:?}"
        );
        assert!(
            enter.contains("else if let Some(id) = self.selected.clone()"),
            "Enter must still no-op without a selection: {enter:?}"
        );
        assert!(
            enter.contains("self.centre_on(&id, window, cx)"),
            "Enter must delegate centring to the shared method: {enter:?}"
        );
        assert!(
            !enter.contains("self.viewport"),
            "Enter must not retain a second, divergent centring path: {enter:?}"
        );
        let centre = function_source(production, "pub(crate) fn centre_on(");
        let compact: String = centre.chars().filter(|ch| !ch.is_whitespace()).collect();
        for needle in [
            "cards.iter().find(|card| card.id == id)",
            "self.viewport.centred_on(",
            "cx.notify()",
        ] {
            let needle: String = needle.chars().filter(|ch| !ch.is_whitespace()).collect();
            assert!(
                compact.contains(&needle),
                "centre_on must preserve Enter's behaviour ({needle:?}): {centre:?}"
            );
        }
    }

    // ---------------------------------------------------------------------------------------
    // Diff mode can end at a revision: the canvas reads that revision's model, and the
    // working tree stays behind it as `base_model`.

    #[test]
    fn display_model_projects_a_revision_basis_from_the_to_snapshot() {
        let production = production_source("view.rs");
        let display = function_source(&production, "fn display_model(");
        for needle in [
            "basis(",
            "Basis::Revision",
            "from_snapshot(",
            "with_removed(",
        ] {
            assert!(
                display.contains(needle),
                "display_model must project the to snapshot when the basis is a revision \
                 ({needle}): {display:?}"
            );
        }
        let basis = function_source(&production, "pub(crate) fn basis(");
        for needle in ["Basis::WorkingTree", "Basis::Revision", "label()"] {
            assert!(
                basis.contains(needle),
                "basis() must name the result's to label ({needle}): {basis:?}"
            );
        }
        let working = function_source(&production, "pub(crate) fn shows_working_tree(");
        assert!(
            working.contains("basis()"),
            "shows_working_tree() must be the inverse of basis(): {working:?}"
        );
    }

    #[test]
    fn apply_load_rebuilds_a_revision_basis_without_refitting() {
        let production = production_source("view.rs");
        let load = function_source(&production, "fn apply_load(");
        for needle in [
            "basis(",
            "refresh_diff(cx)",
            "fit_pending = false",
            "positions.retain(",
            "self.selected",
        ] {
            assert!(
                load.contains(needle),
                "apply_load must keep a revision canvas and its session state ({needle}): {load:?}"
            );
        }
    }

    /// `apply_load`'s debug invariant is a live behaviour in test/debug builds: a reload with a
    /// pending revision compute, a landed result naming a different to side, a failed reload and
    /// a store with no VCS backend must all leave the answered basis alone and never fire it.
    #[gpui::test]
    fn judge2_apply_load_keeps_the_answer_basis_through_pending_and_landed_to_sides(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::diff_engine::{self, DiffSide};
        use crate::diff_view::DiffState;

        init_stage2(cx);
        let store = Store::new();
        let (view, mut cx) = stage2_window!(cx, store);
        let empty = deccy::diff::Snapshot::new();
        let old_request = diff_engine::DiffRequest {
            from: DiffSide::WorkingTree,
            to: DiffSide::Revision("old".into()),
        };
        let old_result = diff_engine::from_snapshots(
            old_request.from.clone(),
            old_request.to.clone(),
            &empty,
            &empty,
        );
        view.update(cx, |view, cx| {
            let mut diff = DiffState::new(old_request.clone());
            diff.result = Some(std::rc::Rc::new(old_result));
            diff.running = false;
            diff.resolve_default = false;
            view.diff = Some(diff);
            cx.notify();
        });
        let basis_and_vcs = |cx: &mut gpui::VisualTestContext| {
            cx.update(|_, app| {
                view.read_with(app, |view: &super::AppView, _| {
                    (
                        view.basis(),
                        view.model.as_ref().map(|model| model.vcs),
                        view.base_model.as_ref().map(|model| model.vcs),
                        view.diff
                            .as_ref()
                            .and_then(|diff| diff.result.as_ref())
                            .map(|result| result.to.clone()),
                    )
                })
            })
        };
        let before = basis_and_vcs(&mut cx);
        assert_eq!(before.0, super::Basis::Revision("old".into()));
        assert_eq!(before.3, Some(DiffSide::Revision("old".into())));

        // A new to side is asked for but has not landed: the displayed basis is still the
        // answered one, and a reload must not move it while that compute is in flight.
        view.update(cx, |view, _| {
            let diff = view.diff.as_mut().expect("diff mode stays on");
            diff.request.to = DiffSide::Revision("new".into());
            diff.generation += 1;
            diff.running = true;
        });
        let fresh = Model::load(&store.root).expect("the empty store still loads");
        view.update(cx, |view, cx| view.apply_load(Ok(fresh), cx));
        let pending = basis_and_vcs(&mut cx);
        assert_eq!(
            pending.0, before.0,
            "a reload must not adopt a pending to side: {pending:?}"
        );
        assert_eq!(pending.3, before.3, "the answered result is unchanged");
        assert_eq!(
            pending.1, pending.2,
            "the projected model keeps the working tree's vcs"
        );
        assert_eq!(
            pending.1,
            Some(deccy::vcs::detect(
                &store.root,
                std::env::var_os("PATH").unwrap_or_default().as_os_str()
            )),
            "the snapshot projection must receive the working model's backend"
        );
        // This fixture has no repository, so the snapshot projection must work with `None`.
        assert_eq!(pending.1, Some(deccy::vcs::Backend::None));

        // A failed reload must leave the same answered basis and canvas in place.
        view.update(cx, |view, cx| {
            view.apply_load(
                Err(crate::model::LoadError::Refusal(
                    deccy::refusal::Refusal::new("the store disappeared"),
                )),
                cx,
            );
        });
        let failed = basis_and_vcs(&mut cx);
        assert_eq!(
            failed.0, before.0,
            "a failed reload must not move the basis"
        );
        assert_eq!(failed.3, before.3);

        // A landed answer naming a different to side legitimately moves the basis, and a
        // further reload of that new basis must keep it.
        let new_request = diff_engine::DiffRequest {
            from: DiffSide::WorkingTree,
            to: DiffSide::Revision("new".into()),
        };
        let new_result = diff_engine::from_snapshots(
            new_request.from.clone(),
            new_request.to.clone(),
            &empty,
            &empty,
        );
        view.update(cx, |view, cx| {
            let generation = view.diff.as_ref().expect("diff stays on").generation;
            view.apply_diff(generation, new_request, Ok(new_result), cx);
        });
        let landed = basis_and_vcs(&mut cx);
        assert_eq!(landed.0, super::Basis::Revision("new".into()));
        assert_eq!(landed.3, Some(DiffSide::Revision("new".into())));
        let fresh_again = Model::load(&store.root).expect("the empty store still loads");
        view.update(cx, |view, cx| view.apply_load(Ok(fresh_again), cx));
        let after = basis_and_vcs(&mut cx);
        assert_eq!(
            after.0, landed.0,
            "a reload of the new basis must keep it: {after:?}"
        );
        assert_eq!(after.1, after.2);
    }

    #[test]
    fn refresh_extras_reads_the_display_basis_not_the_disk_for_a_revision() {
        let production = production_source("view.rs");
        let extras = function_source(&production, "pub(crate) fn refresh_extras(");
        for needle in ["basis(", "shows_working_tree(", "snapshot"] {
            assert!(
                extras.contains(needle),
                "refresh_extras must read snapshot prose under a revision basis \
                 ({needle}): {extras:?}"
            );
        }
        assert!(
            extras.contains("read_rationale("),
            "the working-tree basis must still use panels::read_rationale: {extras:?}"
        );
    }

    // ---------------------------------------------------------------------------------------
    // Text-diff viewer centre precedence and the diff_text_viewer slot.

    #[test]
    fn open_and_close_text_diff_are_the_viewer_lifecycle() {
        let view = production_source("view.rs");
        for sig in ["fn open_text_diff(", "fn close_text_diff("] {
            assert!(view.contains(sig), "AppView must provide {sig}");
        }
        let open = function_source(&view, "fn open_text_diff(");
        assert!(open.contains("diff_text_viewer"), "open_text_diff must set the viewer slot: {open:?}");
        assert!(open.contains("replace_decision"), "open_text_diff must mirror open_editor's dirty refusal: {open:?}");
        assert!(open.contains("is_dirty"), "open_text_diff must refuse on a dirty editor: {open:?}");
        for needle in ["fn close_editor(", "fn open_editor("] {
            assert!(view.contains(needle), "editor lifecycle stays: {needle}");
        }
        let open_editor = function_source(&view, "fn open_editor(");
        assert!(open_editor.contains("diff_text_viewer"), "opening a real editor clears the text-diff viewer: {open_editor:?}");
        let close = function_source(&view, "fn close_text_diff(");
        assert!(close.contains("diff_text_viewer = None") || close.contains("diff_text_viewer.take()"), "close_text_diff clears the slot: {close:?}");
        // A landed diff answer and leaving diff mode both clear the viewer.
        let apply = function_source(&view, "fn apply_diff(");
        assert!(apply.contains("diff_text_viewer"), "a new diff answer clears the viewer: {apply:?}");
        let close_diff = function_source(&view, "fn close_diff(");
        assert!(close_diff.contains("diff_text_viewer"), "leaving diff mode clears the viewer: {close_diff:?}");
        // Esc closes the viewer before clearing the selection.
        let on_key = function_source(&view, "fn on_key(");
        let viewer_at = on_key.find("close_text_diff").expect("Escape arm must close the text-diff viewer");
        assert!(on_key.contains("diff_text_viewer"), "on_key must consult the viewer slot: {on_key:?}");
        let _ = viewer_at;
    }

    // ---------------------------------------------------------------------------------------
    // Stage C (view side): hidden rail, actions_open state, mutual exclusion /
    // dismissal wiring, and the basename-only store label.

    #[test]
    fn stage_c_rail_panel_is_visible_only_with_a_selection() {
        let view = production_source("view.rs");
        let render = function_source(&view, "fn render(");
        assert!(
            render.contains(".visible(self.selected.is_some())"),
            "the right rail resizable_panel must carry .visible(self.selected.is_some()): {render:?}"
        );
        assert!(
            render.contains("panels::render_right_rail("),
            "the rail panel must still mount render_right_rail: {render:?}"
        );
    }

    #[test]
    fn stage_c_actions_open_field_init_and_dismissal_wiring() {
        let view = production_source("view.rs");
        let app_view = brace_block(&view, "pub struct AppView {");
        assert!(
            app_view.contains("actions_open: bool"),
            "AppView must own actions_open: bool: {app_view:?}"
        );
        let new = function_source(&view, "pub fn new(");
        assert!(
            new.contains("actions_open: false"),
            "AppView::new must initialise actions_open: false: {new:?}"
        );

        // Root mouse-down clears it (besides filters_open).
        let render = function_source(&view, "fn render(");
        let key_down = render.find(".on_key_down(").expect("root on_key_down");
        let mouse_down = render[..key_down].rfind(".on_mouse_down(").expect("root on_mouse_down");
        let root_handler = &render[mouse_down..key_down];
        assert!(
            root_handler.contains("actions_open = false"),
            "the root mouse-down handler must clear actions_open: {root_handler:?}"
        );

        // Esc intent closes it before deselecting.
        let on_key = function_source(&view, "fn on_key(");
        let escape = on_key.find("Intent::Escape =>").expect("Escape arm in on_key");
        let arm = &on_key[escape..];
        let actions_at = arm.find("actions_open = false").expect("Escape must close actions_open");
        let deselect_at = arm
            .find("self.selected = None")
            .or_else(|| arm.find("self.selected.take()"))
            .or_else(|| arm.find("clear_selection("))
            .expect("Escape must still deselect");
        assert!(
            actions_at < deselect_at,
            "Escape actions_open=false at {actions_at} must precede deselect at {deselect_at}: {arm:?}"
        );

        // Opening settings closes it.
        let toggle = function_source(&view, "fn toggle_settings(");
        assert!(
            toggle.contains("actions_open = false"),
            "toggle_settings must close the actions menu: {toggle:?}"
        );

        // Filters popover closes it when opening (the other half of the
        // mutual exclusion; the actions half is pinned in panels.rs).
        let panels = production_source("panels.rs");
        let filters = function_source(&panels, "fn render_filters_menu(");
        let open_at = filters.find(".on_open_change(").expect("filters on_open_change");
        let content_at = filters[open_at..].find(".content(").map(|o| open_at + o).expect("filters content");
        let handler = &filters[open_at..content_at];
        assert!(
            handler.contains("actions_open = false"),
            "opening filters must close actions: {handler:?}"
        );
    }

    #[test]
    fn stage_c_store_label_source_is_basename_only() {
        let view = production_source("view.rs");
        let label = function_source(&view, "fn store_label(");
        assert!(
            label.contains(".file_name()"),
            "store_label must read the file_name basename: {label:?}"
        );
        assert!(
            !label.contains(".parent()") && !label.contains("{parent}/{name}"),
            "store_label must not build a parent/name label: {label:?}"
        );
        assert!(
            label.contains("unwrap_or_else") && label.contains(".display()"),
            "store_label must fall back to the root display when file_name is None (the root \"/\" edge): {label:?}"
        );
        let panels = production_source("panels.rs");
        let toolbar = function_source(&panels, "fn render_toolbar(");
        assert!(
            !toolbar.contains(".child(\"deccy-gui\")") && !toolbar.contains("\"deccy-gui\""),
            "render_toolbar must not contain a deccy-gui title child: {toolbar:?}"
        );
    }

    #[gpui::test]
    fn stage_c_store_label_returns_file_name_only(cx: &mut gpui::TestAppContext) {
        init_stage2(cx);
        let store = Store::new();
        let expected = store
            .root
            .file_name()
            .expect("fixture root has a file name")
            .to_string_lossy()
            .into_owned();
        let (view, mut cx) = stage2_window!(cx, store);
        draw_stage2(&mut cx, 2);
        let label = view.read_with(cx, |view: &super::AppView, _| view.store_label());
        assert_eq!(
            label, expected,
            "store_label must return only the file_name basename"
        );
    }

    // -----------------------------------------------------------------------------------
    // Stage B (group-by-type wiring): view state, settings load, rebuild
    // branch and the toggle. Source pins in the established style (toggle_hide
    // analogues); the grouped behaviour itself is covered behaviourally in
    // graph_pane tests.

    #[test]
    fn stage_b_group_by_type_field_defaults_true_and_applies_from_settings() {
        let view = production_source("view.rs");
        let app_view = brace_block(&view, "pub struct AppView {");
        assert!(
            app_view.contains("group_by_type: bool"),
            "AppView must own the group_by_type view state: {app_view:?}"
        );
        let new = function_source(&view, "pub fn new(");
        assert!(
            new.contains("group_by_type: true"),
            "AppView::new must initialise group_by_type to true (matching Settings::default): {new:?}"
        );
        let apply = function_source(&view, "fn apply_settings_to(");
        assert!(
            apply.lines().any(|line| {
                line.contains("group_by_type") && line.contains("settings.group_by_type")
            }),
            "apply_settings_to must copy settings.group_by_type into the view: {apply:?}"
        );
        let new_at = new.find("apply_settings_to(").or_else(|| {
            new.lines()
                .any(|line| line.contains("group_by_type") && line.contains("settings.group_by_type"))
                .then_some(0)
        });
        assert!(
            new_at.is_some(),
            "AppView::new must apply loaded settings (incl. groupByType) via its settings path: {new:?}"
        );
    }

    #[test]
    fn stage_b_rebuild_layout_branches_grouped_vs_flow_and_keeps_positions() {
        let view = production_source("view.rs");
        let rebuild = function_source(&view, "fn rebuild_layout(");
        let compact: String = rebuild.chars().filter(|ch| !ch.is_whitespace()).collect();
        assert!(
            compact.contains("ifself.group_by_type") || compact.contains("self.group_by_type"),
            "rebuild_layout must branch on self.group_by_type: {rebuild:?}"
        );
        assert!(
            rebuild.contains("layout::layout_by_type(") || rebuild.contains("layout_by_type(model"),
            "the grouped branch must call layout_by_type(model, hide): {rebuild:?}"
        );
        assert!(
            rebuild.contains("self.hide_connectors"),
            "both branches must honour hide_connectors: {rebuild:?}"
        );
        assert!(
            rebuild.contains("layout_visible(model,&self.positions")
                || rebuild.contains("layout_visible(model, &self.positions"),
            "the flow branch must keep layout_visible(model, &self.positions, hide): {rebuild:?}"
        );
        let grouped_at = rebuild.find("layout_by_type(").expect("grouped branch");
        let flow_at = rebuild.find("layout_visible(").expect("flow branch");
        assert!(
            grouped_at != flow_at,
            "grouped and flow projections must both be present: {rebuild:?}"
        );
        assert!(
            !rebuild.contains("positions.clear") && !rebuild.contains("positions.retain"),
            "rebuild_layout must not touch manual positions (grouped ignores, flow restores): {rebuild:?}"
        );
    }

    #[test]
    fn stage_b_toggle_group_by_type_flips_persists_clears_drag_and_refits() {
        let view = production_source("view.rs");
        let toggle = function_source(&view, "fn toggle_group_by_type(");
        let compact: String = toggle.chars().filter(|ch| !ch.is_whitespace()).collect();
        assert!(
            compact.contains("self.group_by_type=!self.group_by_type"),
            "toggle_group_by_type must flip the view state: {toggle:?}"
        );
        assert!(
            toggle.contains("settings.group_by_type"),
            "the toggle must sync settings.group_by_type: {toggle:?}"
        );
        let persists = ["persist_settings(", "save_settings(", "write_settings(", "fs::write("]
            .iter()
            .any(|needle| toggle.contains(needle));
        assert!(persists, "the toggle must persist settings (best effort): {toggle:?}");
        assert!(
            !toggle.contains(".unwrap(") && !toggle.contains(".expect("),
            "settings persistence in the toggle must be best effort, never panic: {toggle:?}"
        );
        if toggle.contains("persist_settings(") {
            let persist = function_source(&view, "fn persist_settings(");
            assert!(
                persist.lines().any(|line| {
                    line.contains("settings::render(") && line.contains("self.settings")
                }),
                "persist_settings must render the merged self.settings: {persist:?}"
            );
            assert!(
                !persist.contains(".unwrap(") && !persist.contains(".expect("),
                "persist_settings must tolerate I/O errors (notice, not panic): {persist:?}"
            );
        }
        assert!(
            toggle.contains("card_drag = None") || toggle.contains("card_drag.take("),
            "toggling grouping on must clear any active card drag: {toggle:?}"
        );
        assert!(
            toggle.contains("rebuild_layout("),
            "the toggle must rebuild the layout: {toggle:?}"
        );
        assert!(
            toggle.contains("fit_pending = true"),
            "the toggle must request a refit: {toggle:?}"
        );
        assert!(toggle.contains("cx.notify()"), "the toggle must notify: {toggle:?}");
        assert!(
            !toggle.contains("positions.clear") && !toggle.contains("positions.retain"),
            "toggling must keep manual positions so flow mode restores them: {toggle:?}"
        );
        let notify_at = toggle.find("cx.notify()").expect("notify in toggle");
        let _ = notify_at;
    }

    #[test]
    fn stage_b_toggling_group_by_type_persists_group_by_type_without_unwrap() {
        let view = production_source("view.rs");
        let toggle = function_source(&view, "fn toggle_group_by_type(");
        assert!(
            view.contains("self.settings.group_by_type"),
            "the view must update self.settings.group_by_type"
        );
        assert!(view.contains("settings::render("), "persist rendered settings");
        assert!(view.contains("notice = Some("), "report settings I/O errors as notices");
        assert!(
            !toggle.contains("Settings::default()"),
            "toggling must persist the merged settings, not a fresh default: {toggle:?}"
        );
    }

    // -----------------------------------------------------------------------------------
    // Group layout mode (lanes vs clusters): view state, settings load, rebuild branch and
    // the setter. Source pins in the established style; the geometric behaviour lives in
    // the layout contract tests.

    #[test]
    fn group_layout_field_defaults_lanes_and_applies_from_settings() {
        let view = production_source("view.rs");
        let app_view = brace_block(&view, "pub struct AppView {");
        assert!(
            app_view.contains("group_layout: GroupLayout"),
            "AppView must own the group_layout view state: {app_view:?}"
        );
        let new = function_source(&view, "pub fn new(");
        assert!(
            new.contains("group_layout: GroupLayout::Lanes")
                || new.contains("group_layout: crate::settings::GroupLayout::Lanes")
                || new.contains("group_layout: Default::default()"),
            "AppView::new must initialise group_layout to Lanes: {new:?}"
        );
        let apply = function_source(&view, "fn apply_settings_to(");
        assert!(
            apply.lines().any(|line| {
                line.contains("group_layout") && line.contains("settings.group_layout")
            }),
            "apply_settings_to must copy settings.group_layout into the view: {apply:?}"
        );
    }

    #[test]
    fn rebuild_layout_chooses_lanes_or_clusters_for_grouped_mode() {
        let view = production_source("view.rs");
        let rebuild = function_source(&view, "fn rebuild_layout(");
        assert!(
            rebuild.contains("self.group_by_type"),
            "rebuild_layout must still branch on group_by_type: {rebuild:?}"
        );
        assert!(
            rebuild.contains("self.group_layout"),
            "the grouped branch must choose by self.group_layout: {rebuild:?}"
        );
        assert!(
            rebuild.contains("layout_by_type("),
            "lanes mode must still call layout_by_type: {rebuild:?}"
        );
        assert!(
            rebuild.contains("layout_by_type_clusters("),
            "clusters mode must call layout_by_type_clusters: {rebuild:?}"
        );
        assert!(
            rebuild.contains("GroupLayout::Lanes")
                || rebuild.contains("GroupLayout::Clusters")
                || rebuild.contains("Lanes =>")
                || rebuild.contains("Clusters =>"),
            "the branch must name the layout mode(s): {rebuild:?}"
        );
        assert!(
            rebuild.contains("layout_visible(model, &self.positions")
                || rebuild.contains("layout_visible(model,&self.positions"),
            "the ungrouped branch must keep the flow layout exactly as now: {rebuild:?}"
        );
    }

    #[test]
    fn set_group_layout_updates_state_persists_clears_drag_rebuilds_refits_and_notifies() {
        let view = production_source("view.rs");
        let setter = function_source(&view, "fn set_group_layout(");
        let compact: String = setter.chars().filter(|ch| !ch.is_whitespace()).collect();
        assert!(
            compact.contains("self.group_layout=layout") || compact.contains("self.group_layout="),
            "set_group_layout must update the view state from its argument: {setter:?}"
        );
        assert!(
            setter.contains("settings.group_layout"),
            "set_group_layout must sync self.settings.group_layout: {setter:?}"
        );
        assert!(
            setter.contains("persist_settings("),
            "set_group_layout must persist the choice best effort: {setter:?}"
        );
        assert!(
            !setter.contains(".unwrap(") && !setter.contains(".expect("),
            "persisting the layout choice must never panic: {setter:?}"
        );
        assert!(
            setter.contains("card_drag = None") || setter.contains("card_drag.take("),
            "changing the layout must clear an active card drag: {setter:?}"
        );
        assert!(
            setter.contains("rebuild_layout("),
            "changing the layout must rebuild: {setter:?}"
        );
        assert!(
            setter.contains("fit_pending = true"),
            "changing the layout must request a refit: {setter:?}"
        );
        assert!(setter.contains("cx.notify()"), "changing the layout must notify: {setter:?}");
    }
    // ---------------------------------------------------------------------------------------
    // Stage B1: multi-node graph selection (primary stays `view.selected`).

    /// A four-card working-tree store: decisions `a`, `b`, `c` in store order, a connector
    /// `conn` pinned between `a` and `b`, and a dangling pin whose target is a ghost `ghost`.
    struct SelectionFixture {
        a: String,
        b: String,
        c: String,
        conn: String,
        ghost: String,
    }

    fn selection_fixture(store: &Store) -> SelectionFixture {
        let a = "x".repeat(32);
        let b = "y".repeat(32);
        let c = "z".repeat(32);
        let conn = "w".repeat(32);
        let ghost = "q".repeat(32);
        let zero = "0".repeat(64);
        for (id, title) in [(&a, "A"), (&b, "B"), (&c, "C")] {
            fs::write(
                store.root.join(".deccy/nodes").join(format!("{id}.json")),
                format!(
                    "{{\"claims\":{{}},\"id\":\"{id}\",\"kind\":\"decision\",\"rationale\":null,\"title\":\"{title}\",\"type\":\"text\"}}\n"
                ),
            )
            .expect("write decision fixture");
        }
        fs::write(
            store.root.join(".deccy/nodes").join(format!("{conn}.json")),
            format!(
                "{{\"claims\":{{}},\"id\":\"{conn}\",\"kind\":\"connector\",\"rationale\":null,\"title\":\"Check\",\"type\":\"non-contradiction\",\"head\":[{{\"at\":\"{zero}\",\"id\":\"{a}\"}}],\"tail\":[{{\"at\":\"{zero}\",\"id\":\"{ghost}\"}},{{\"at\":\"{zero}\",\"id\":\"{b}\"}}]}}\n"
            ),
        )
        .expect("write connector fixture");
        SelectionFixture { a, b, c, conn, ghost }
    }

    #[gpui::test]
    fn stage_b1_toggle_click_builds_multi_selection_and_promotes_in_store_order(
        cx: &mut gpui::TestAppContext,
    ) {
        init_stage2(cx);
        let store = Store::new();
        let fixture = selection_fixture(&store);
        let (view, mut cx) = stage2_window!(cx, store);
        // Collapsed by default only roots a/c show; these semantics need the full graph.
        view.update(cx, |view, cx| view.expand_all(cx));
        let order = view.read_with(cx, |view: &super::AppView, _| {
            let model = view.model.as_ref().expect("fixture must load");
            (model.order.clone(), model.ghosts.contains_key(&fixture.ghost))
        });
        assert!(
            order.1,
            "fixture must contain the dangling-pin ghost: {:?}",
            order.0
        );
        let (a, b, c) = (fixture.a, fixture.b, fixture.c);
        let (ghost, unknown) = (fixture.ghost, "p".repeat(32));

        // Plain selection is single and anchors there; unknown/ghost ids never select.
        view.update(cx, |view, cx| view.select(a.clone(), cx));
        view.read_with(cx, |view: &super::AppView, _| {
            assert_eq!(view.selected.as_deref(), Some(a.as_str()));
            assert_eq!(view.selected_ids(), vec![a.clone()]);
            assert!(view.is_selected(&a));
            assert!(!view.is_selected(&b));
        });
        view.update(cx, |view, cx| view.select(ghost.clone(), cx));
        view.read_with(cx, |view: &super::AppView, _| {
            assert_eq!(view.selected.as_deref(), Some(a.as_str()), "ghost click must not select");
            assert_eq!(view.selected_ids(), vec![a.clone()]);
        });
        view.update(cx, |view, cx| view.select(unknown.clone(), cx));
        view.read_with(cx, |view: &super::AppView, _| {
            assert_eq!(view.selected.as_deref(), Some(a.as_str()), "unknown click must not select");
        });

        // Toggling adds, makes the new node primary, and keeps the old primary as an extra.
        view.update(cx, |view, cx| view.select_toggle(b.clone(), cx));
        view.read_with(cx, |view: &super::AppView, _| {
            assert_eq!(view.selected.as_deref(), Some(b.as_str()));
            assert_eq!(view.selected_ids(), vec![a.clone(), b.clone()]);
            assert!(view.is_selected(&a) && view.is_selected(&b));
            assert!(!view.is_selected(&c));
        });

        view.update(cx, |view, cx| view.select_toggle(c.clone(), cx));
        view.read_with(cx, |view: &super::AppView, _| {
            assert_eq!(view.selected.as_deref(), Some(c.as_str()));
            assert_eq!(view.selected_ids(), vec![a.clone(), b.clone(), c.clone()]);
        });

        // Removing a non-primary extra leaves the primary alone.
        view.update(cx, |view, cx| view.select_toggle(b.clone(), cx));
        view.read_with(cx, |view: &super::AppView, _| {
            assert_eq!(view.selected.as_deref(), Some(c.as_str()));
            assert_eq!(view.selected_ids(), vec![a.clone(), c.clone()]);
            assert!(!view.is_selected(&b));
        });

        // Removing the primary promotes the earliest remaining selected node in store order.
        view.update(cx, |view, cx| view.select_toggle(c.clone(), cx));
        view.read_with(cx, |view: &super::AppView, _| {
            assert_eq!(view.selected.as_deref(), Some(a.as_str()));
            assert_eq!(view.selected_ids(), vec![a.clone()]);
        });

        // Removing the last selected node clears primary and extras; ghost/unknown toggles no-op.
        view.update(cx, |view, cx| view.select_toggle(a.clone(), cx));
        view.read_with(cx, |view: &super::AppView, _| {
            assert_eq!(view.selected, None);
            assert!(view.selected_ids().is_empty());
            assert!(!view.is_selected(&a));
        });
        view.update(cx, |view, cx| view.select_toggle(ghost.clone(), cx));
        view.update(cx, |view, cx| view.select_toggle(unknown.clone(), cx));
        view.read_with(cx, |view: &super::AppView, _| {
            assert_eq!(view.selected, None);
            assert!(view.selected_ids().is_empty());
        });

        // Direct select(id) remains single-selection and clears extras.
        view.update(cx, |view, cx| {
            view.select(a.clone(), cx);
            view.select_toggle(c.clone(), cx);
        });
        view.read_with(cx, |view: &super::AppView, _| {
            assert_eq!(view.selected_ids(), vec![a.clone(), c.clone()]);
        });
        view.update(cx, |view, cx| view.select(b.clone(), cx));
        view.read_with(cx, |view: &super::AppView, _| {
            assert_eq!(view.selected.as_deref(), Some(b.as_str()));
            assert_eq!(view.selected_ids(), vec![b.clone()], "select(id) clears extras");
        });
    }

    #[gpui::test]
    fn stage_b1_shift_click_extends_visible_store_order_union_and_ignores_ghosts(
        cx: &mut gpui::TestAppContext,
    ) {
        init_stage2(cx);
        let store = Store::new();
        let fixture = selection_fixture(&store);
        let (view, mut cx) = stage2_window!(cx, store);
        view.update(cx, |view, cx| view.expand_all(cx));
        let (a, b, c) = (fixture.a, fixture.b, fixture.c);

        view.update(cx, |view, cx| view.select(a.clone(), cx));
        view.update(cx, |view, cx| view.select_extend(c.clone(), cx));
        view.read_with(cx, |view: &super::AppView, _| {
            assert_eq!(view.selected.as_deref(), Some(c.as_str()));
            assert_eq!(view.selected_ids(), vec![a.clone(), b.clone(), c.clone()]);
        });

        // A new plain click resets the anchor and extras; extension then runs from there.
        view.update(cx, |view, cx| view.select(b.clone(), cx));
        view.update(cx, |view, cx| view.select_extend(a.clone(), cx));
        view.read_with(cx, |view: &super::AppView, _| {
            assert_eq!(view.selected.as_deref(), Some(a.as_str()));
            assert_eq!(view.selected_ids(), vec![a.clone(), b.clone()]);
        });

        // Ineligible ghost/unknown shift clicks do not change the selection.
        view.update(cx, |view, cx| view.select_extend(fixture.ghost.clone(), cx));
        view.update(cx, |view, cx| view.select_extend("p".repeat(32), cx));
        view.read_with(cx, |view: &super::AppView, _| {
            assert_eq!(view.selected.as_deref(), Some(a.as_str()));
            assert_eq!(view.selected_ids(), vec![a.clone(), b.clone()]);
        });
    }

    #[gpui::test]
    fn stage_b1_hide_connectors_drops_hidden_connectors_and_promotes_or_clears(
        cx: &mut gpui::TestAppContext,
    ) {
        init_stage2(cx);
        let store = Store::new();
        let fixture = selection_fixture(&store);
        let (view, mut cx) = stage2_window!(cx, store);
        view.update(cx, |view, cx| view.expand_all(cx));
        let (a, conn) = (fixture.a, fixture.conn);

        // Select decision a plus connector; connector becomes primary.
        view.update(cx, |view, cx| {
            view.select(a.clone(), cx);
            view.select_toggle(conn.clone(), cx);
        });
        view.read_with(cx, |view: &super::AppView, _| {
            assert_eq!(view.selected.as_deref(), Some(conn.as_str()));
            assert!(view.selected_ids().contains(&a));
            assert!(view.selected_ids().contains(&conn));
        });

        // Hiding connectors drops the connector and promotes remaining decision a.
        view.update(cx, |view, cx| view.toggle_hide_connectors(cx));
        view.read_with(cx, |view: &super::AppView, _| {
            assert_eq!(view.selected.as_deref(), Some(a.as_str()));
            assert_eq!(view.selected_ids(), vec![a.clone()]);
            assert!(!view.is_selected(&conn));
        });

        // Hidden connectors are not selectable by plain/toggle/extend while hidden.
        view.update(cx, |view, cx| view.select_toggle(conn.clone(), cx));
        view.update(cx, |view, cx| view.select_extend(conn.clone(), cx));
        view.read_with(cx, |view: &super::AppView, _| {
            assert!(!view.is_selected(&conn));
            assert_eq!(view.selected_ids(), vec![a.clone()]);
        });

        // Show connectors again, select only the connector, then hide: no remaining
        // node to promote, so the whole selection clears.
        view.update(cx, |view, cx| view.toggle_hide_connectors(cx));
        view.update(cx, |view, cx| view.select(conn.clone(), cx));
        view.update(cx, |view, cx| view.toggle_hide_connectors(cx));
        view.read_with(cx, |view: &super::AppView, _| {
            assert_eq!(view.selected, None);
            assert!(view.selected_ids().is_empty());
            assert!(!view.is_selected(&conn));
        });
    }

    #[gpui::test]
    fn stage_b1_escape_and_clear_selection_drop_all_selected_nodes(
        cx: &mut gpui::TestAppContext,
    ) {
        use gpui::test::TestWindowExt;
        init_stage2(cx);
        let store = Store::new();
        let fixture = selection_fixture(&store);
        let (view, mut cx) = stage2_window!(cx, store);
        view.update(cx, |view, cx| view.expand_all(cx));
        let (a, b) = (fixture.a, fixture.b);
        view.update(cx, |view, cx| {
            view.select(a.clone(), cx);
            view.select_toggle(b.clone(), cx);
        });
        draw_stage2(&mut cx, 2);
        view.read_with(cx, |view: &super::AppView, _| {
            assert_eq!(view.selected_ids(), vec![a.clone(), b.clone()]);
        });
        cx.update(|window, cx| window.press("escape", cx));
        view.read_with(cx, |view: &super::AppView, _| {
            assert_eq!(view.selected, None, "Escape must clear the primary selection");
            assert!(view.selected_ids().is_empty(), "Escape must clear extras too");
            assert!(!view.is_selected(&a) && !view.is_selected(&b));
        });

        // The shared clear helper drops every selected node and the prose extras.
        view.update(cx, |view, cx| {
            view.select(a.clone(), cx);
            view.select_toggle(b.clone(), cx);
        });
        view.update(cx, |view, cx| view.clear_selection(cx));
        view.read_with(cx, |view: &super::AppView, _| {
            assert_eq!(view.selected, None);
            assert!(view.selected_ids().is_empty());
            assert!(view.prose.is_none() && view.prose_view.is_none());
        });
    }

    #[gpui::test]
    fn stage_b1_diff_mode_clears_extras_and_modifier_clicks_stay_single(
        cx: &mut gpui::TestAppContext,
    ) {
        init_stage2(cx);
        let store = Store::new();
        let fixture = selection_fixture(&store);
        let (view, mut cx) = stage2_window!(cx, store);
        view.update(cx, |view, cx| view.expand_all(cx));
        let (a, b, c) = (fixture.a, fixture.b, fixture.c);
        view.update(cx, |view, cx| {
            view.select(a.clone(), cx);
            view.select_toggle(b.clone(), cx);
        });
        view.read_with(cx, |view: &super::AppView, _| {
            assert_eq!(view.selected_ids(), vec![a.clone(), b.clone()]);
        });

        // Entering diff mode keeps only the primary.
        view.update(cx, |view, cx| view.toggle_diff(cx));
        view.read_with(cx, |view: &super::AppView, _| {
            assert!(view.diff.is_some(), "fixture must enter diff mode");
            assert_eq!(view.selected.as_deref(), Some(b.as_str()));
            assert_eq!(view.selected_ids(), vec![b.clone()], "diff mode drops extras");
        });

        // Platform-modifier click in diff mode behaves like plain single select
        // (the safe pre-Stage-B1 behavior): it replaces primary and creates no extras.
        view.update(cx, |view, cx| view.select_toggle(c.clone(), cx));
        view.read_with(cx, |view: &super::AppView, _| {
            assert_eq!(view.selected.as_deref(), Some(c.as_str()));
            assert_eq!(view.selected_ids(), vec![c.clone()]);
            assert!(!view.is_selected(&a) && !view.is_selected(&b));
        });
        // Shift-extension also degrades to plain single select in diff mode.
        view.update(cx, |view, cx| view.select_extend(a.clone(), cx));
        view.read_with(cx, |view: &super::AppView, _| {
            assert_eq!(view.selected.as_deref(), Some(a.as_str()));
            assert_eq!(view.selected_ids(), vec![a.clone()]);
        });
        view.update(cx, |view, cx| view.close_diff(cx));
    }

    #[gpui::test]
    fn stage_b1_reload_reconciles_selection_and_promotes_or_clears(
        cx: &mut gpui::TestAppContext,
    ) {
        init_stage2(cx);
        let store = Store::new();
        let fixture = selection_fixture(&store);
        let (view, mut cx) = stage2_window!(cx, store);
        view.update(cx, |view, cx| view.expand_all(cx));
        let (a, b, c) = (fixture.a, fixture.b, fixture.c);
        view.update(cx, |view, cx| {
            view.select(a.clone(), cx);
            view.select_toggle(b.clone(), cx);
            view.select_toggle(c.clone(), cx);
        });
        view.read_with(cx, |view: &super::AppView, _| {
            assert_eq!(view.selected.as_deref(), Some(c.as_str()));
            assert_eq!(view.selected_ids(), vec![a.clone(), b.clone(), c.clone()]);
        });

        // Drop an extra: it leaves the selection, primary stays.
        fs::remove_file(store.root.join(".deccy/nodes").join(format!("{b}.json")))
            .expect("remove b");
        let fresh = Model::load(&store.root).expect("reload without b");
        view.update(cx, |view, cx| view.apply_load(Ok(fresh), cx));
        view.read_with(cx, |view: &super::AppView, _| {
            assert_eq!(view.selected.as_deref(), Some(c.as_str()));
            assert_eq!(view.selected_ids(), vec![a.clone(), c.clone()]);
            assert!(!view.is_selected(&b));
        });

        // Drop the primary: promote the earliest remaining selected node in store order.
        fs::remove_file(store.root.join(".deccy/nodes").join(format!("{c}.json")))
            .expect("remove c");
        let fresh = Model::load(&store.root).expect("reload without c");
        view.update(cx, |view, cx| view.apply_load(Ok(fresh), cx));
        view.read_with(cx, |view: &super::AppView, _| {
            assert_eq!(view.selected.as_deref(), Some(a.as_str()));
            assert_eq!(view.selected_ids(), vec![a.clone()]);
        });

        // Drop the last selected node: everything clears (no extras without primary).
        fs::remove_file(store.root.join(".deccy/nodes").join(format!("{a}.json")))
            .expect("remove a");
        let fresh = Model::load(&store.root).expect("reload without a");
        view.update(cx, |view, cx| view.apply_load(Ok(fresh), cx));
        view.read_with(cx, |view: &super::AppView, _| {
            assert_eq!(view.selected, None);
            assert!(view.selected_ids().is_empty());
        });
    }

    #[gpui::test]
    fn stage_b1_keyboard_navigation_and_search_cycling_clear_extras(
        cx: &mut gpui::TestAppContext,
    ) {
        use gpui::test::TestWindowExt;
        init_stage2(cx);
        let store = Store::new();
        let fixture = selection_fixture(&store);
        let (view, mut cx) = stage2_window!(cx, store);
        view.update(cx, |view, cx| view.expand_all(cx));
        let (a, b, c) = (fixture.a.clone(), fixture.b.clone(), fixture.c.clone());
        let conn = fixture.conn.clone();

        // j advances in store order through select(id), which clears extras.
        view.update(cx, |view, cx| {
            view.select(a.clone(), cx);
            view.select_toggle(b.clone(), cx);
        });
        draw_stage2(&mut cx, 2);
        cx.update(|window, cx| window.press("j", cx));
        view.read_with(cx, |view: &super::AppView, _| {
            assert_eq!(view.selected.as_deref(), Some(c.as_str()), "j moves from b to c");
            assert_eq!(view.selected_ids(), vec![c.clone()], "j clears extras");
        });

        // k also remains single-selection. The fixture's connector is the last card in
        // visible store order (decisions sort before connectors), so k from a wraps there.
        view.update(cx, |view, cx| view.select_toggle(a.clone(), cx));
        view.read_with(cx, |view: &super::AppView, _| {
            assert_eq!(view.selected.as_deref(), Some(a.as_str()));
            assert_eq!(view.selected_ids(), vec![a.clone(), c.clone()]);
        });
        cx.update(|window, cx| window.press("k", cx));
        view.read_with(cx, |view: &super::AppView, _| {
            assert_eq!(view.selected.as_deref(), Some(conn.as_str()), "k wraps from a to the last visible card");
            assert_eq!(view.selected_ids(), vec![conn.clone()], "k clears extras");
        });

        // Search match cycling also goes through single-selection select(id).
        view.update(cx, |view, cx| {
            view.select(a.clone(), cx);
            view.select_toggle(b.clone(), cx);
            view.search.query = "zzzz".to_string();
        });
        view.update(cx, |view, cx| view.cycle_search(true, cx));
        view.read_with(cx, |view: &super::AppView, _| {
            assert_eq!(view.selected.as_deref(), Some(c.as_str()));
            assert_eq!(view.selected_ids(), vec![c.clone()], "search cycling clears extras");
        });
    }

    /// JUDGE (expansion): j/k must navigate the *visible* set only. In the
    /// collapsed-by-default fixture the visible decisions are the roots b and
    /// c (a is b's conclusion via the connector, so a is hidden), so k/j at
    /// the visible-set boundaries must wrap within {b, c}, not stall on the
    /// hidden a / connector that follow in the full store order.
    #[gpui::test]
    fn judge_jk_navigation_only_sees_visible_nodes(
        cx: &mut gpui::TestAppContext,
    ) {
        use gpui::test::TestWindowExt;
        init_stage2(cx);
        let store = Store::new();
        let fixture = selection_fixture(&store);
        let (view, mut cx) = stage2_window!(cx, store);
        let (a, b, c) = (fixture.a.clone(), fixture.b.clone(), fixture.c.clone());
        let visible = view.read_with(cx, |view: &super::AppView, _| view.visible_order());
        assert_eq!(
            visible,
            vec![b.clone(), c.clone()],
            "premise: collapsed default shows only roots b and c: {visible:?}"
        );
        view.update(cx, |view, cx| view.select(b.clone(), cx));
        draw_stage2(&mut cx, 2);
        // k from the first visible node wraps to the last visible node (c).
        // Walking the full store order instead would land on hidden a and stall.
        cx.update(|window, cx| window.press("k", cx));
        view.read_with(cx, |view: &super::AppView, _| {
            assert_eq!(
                view.selected.as_deref(),
                Some(c.as_str()),
                "k must wrap within the visible set to c, skipping hidden a rather than stalling"
            );
            assert!(!view.is_selected(&a), "hidden a must never be selected by k");
        });
        // j from the last visible node wraps back to the first visible node (b),
        // not to the hidden connector that follows c in the full store order.
        cx.update(|window, cx| window.press("j", cx));
        view.read_with(cx, |view: &super::AppView, _| {
            assert_eq!(
                view.selected.as_deref(),
                Some(b.as_str()),
                "j must wrap within the visible set back to b"
            );
            assert!(!view.is_selected(&a), "hidden a must never be selected by j");
        });
    }

    /// JUDGE (expansion): search temporarily reveals hidden matches, but when
    /// the query narrows so a selected match is hidden again, the selection
    /// must reconcile to the visible set (as collapsing/hiding connectors do)
    /// instead of pointing at a card that is no longer laid out.
    #[gpui::test]
    fn judge_search_narrowing_reconciles_selection_hidden_again(
        cx: &mut gpui::TestAppContext,
    ) {
        init_stage2(cx);
        let store = Store::new();
        let fixture = selection_fixture(&store);
        let (view, mut cx) = stage2_window!(cx, store);
        let a = fixture.a.clone();
        // a is hidden by default (b's conclusion). Searching its full id
        // (unique to a) reveals it and cycling selects it.
        view.update(cx, |view, cx| {
            view.search.query = a.clone();
            view.refresh_search_expansion(cx);
            view.cycle_search(true, cx);
        });
        view.read_with(cx, |view: &super::AppView, _| {
            assert_eq!(
                view.selected.as_deref(),
                Some(a.as_str()),
                "premise: search revealed and selected hidden a"
            );
        });
        // Narrowing to a non-matching query (still active) re-hides a.
        view.update(cx, |view, cx| {
            view.search.query = "no-match-zzz".to_string();
            view.refresh_search_expansion(cx);
        });
        view.read_with(cx, |view: &super::AppView, _| {
            assert!(
                !view.visible_order().contains(&a),
                "premise: a is hidden again after narrowing: {:?}",
                view.visible_order()
            );
            assert_eq!(
                view.selected, None,
                "a selection hidden by search narrowing must be reconciled away"
            );
            assert!(
                view.selected_ids().is_empty(),
                "no hidden node may remain in the effective selection"
            );
        });
    }

    #[gpui::test]
    fn stage_b1_direct_assignment_and_ghost_rejection_keep_selection_invariants(
        cx: &mut gpui::TestAppContext,
    ) {
        init_stage2(cx);
        let store = Store::new();
        let fixture = selection_fixture(&store);
        let (view, mut cx) = stage2_window!(cx, store);
        view.update(cx, |view, cx| view.expand_all(cx));
        let (a, b, c) = (fixture.a, fixture.b, fixture.c);
        let ghost = fixture.ghost;
        let unknown = "p".repeat(32);

        // Build a three-node selection: plain a anchors there, toggle b then c.
        view.update(cx, |view, cx| {
            view.select(a.clone(), cx);
            view.select_toggle(b.clone(), cx);
            view.select_toggle(c.clone(), cx);
        });
        view.read_with(cx, |view: &super::AppView, _| {
            assert_eq!(view.selected.as_deref(), Some(c.as_str()));
            assert_eq!(view.selected_ids(), vec![a.clone(), b.clone(), c.clone()]);
            assert_eq!(view.selection.anchor(), Some(a.as_str()));
            assert_eq!(view.selection.extras().len(), 2);
        });

        // Ghost and unknown ids are rejected by every selection operation without
        // touching the current multi-selection or its anchor.
        for ineligible in [ghost.clone(), unknown.clone()] {
            view.update(cx, |view, cx| {
                view.select(ineligible.clone(), cx);
                view.select_toggle(ineligible.clone(), cx);
                view.select_extend(ineligible.clone(), cx);
            });
            view.read_with(cx, |view: &super::AppView, _| {
                assert_eq!(view.selected.as_deref(), Some(c.as_str()));
                assert_eq!(view.selected_ids(), vec![a.clone(), b.clone(), c.clone()]);
                assert_eq!(view.selection.anchor(), Some(a.as_str()));
                assert_eq!(view.selection.extras().len(), 2);
            });
        }

        // A direct assignment to `view.selected` is read as a fresh single selection
        // (no stale extras), and the next mutation syncs the internal anchor there too.
        view.update(cx, |view, _| {
            view.selected = Some(b.clone());
        });
        view.read_with(cx, |view: &super::AppView, _| {
            assert_eq!(view.selected_ids(), vec![b.clone()]);
            assert!(view.is_selected(&b));
            assert!(!view.is_selected(&a) && !view.is_selected(&c));
        });
        view.update(cx, |view, cx| view.select_extend(c.clone(), cx));
        view.read_with(cx, |view: &super::AppView, _| {
            assert_eq!(view.selected.as_deref(), Some(c.as_str()));
            assert_eq!(view.selected_ids(), vec![b.clone(), c.clone()]);
            assert_eq!(view.selection.anchor(), Some(b.as_str()));
            assert!(
                !view.is_selected(&a),
                "a direct assignment must not let the previous selection's anchor leak into the range"
            );
        });

        // Direct assignment to None hides the stale internal selection and the next
        // operation starts clean rather than resurrecting old extras.
        view.update(cx, |view, _| {
            view.selected = None;
        });
        view.read_with(cx, |view: &super::AppView, _| {
            assert_eq!(view.selected, None);
            assert!(view.selected_ids().is_empty());
            assert!(!view.is_selected(&b) && !view.is_selected(&c));
        });
        view.update(cx, |view, cx| view.select_toggle(a.clone(), cx));
        view.read_with(cx, |view: &super::AppView, _| {
            assert_eq!(view.selected.as_deref(), Some(a.as_str()));
            assert_eq!(view.selected_ids(), vec![a.clone()]);
            assert!(view.selection.extras().is_empty());
            assert_eq!(view.selection.anchor(), Some(a.as_str()));
        });

        // Plain select(id) on the current primary still clears extras and re-anchors.
        view.update(cx, |view, cx| {
            view.select_toggle(b.clone(), cx);
            view.select_toggle(c.clone(), cx);
        });
        view.update(cx, |view, cx| view.select(c.clone(), cx));
        view.read_with(cx, |view: &super::AppView, _| {
            assert_eq!(view.selected.as_deref(), Some(c.as_str()));
            assert_eq!(view.selected_ids(), vec![c.clone()]);
            assert!(view.selection.extras().is_empty());
            assert_eq!(view.selection.anchor(), Some(c.as_str()));
        });
    }

    #[gpui::test]
    fn stage_b1_clear_paths_drop_real_prose_extras_and_selection_state(
        cx: &mut gpui::TestAppContext,
    ) {
        use gpui::test::TestWindowExt;
        init_stage2(cx);
        let store = Store::new();
        let fixture = selection_fixture(&store);
        let (a, c) = (fixture.a, fixture.c);
        // Give c real prose so `prose` is distinguishable from its empty default.
        fs::create_dir_all(store.root.join(".deccy/rationale")).expect("create rationale dir");
        fs::write(store.root.join(".deccy/rationale/c.md"), b"c prose\n")
            .expect("write rationale fixture");
        fs::write(
            store.root.join(".deccy/nodes").join(format!("{c}.json")),
            format!(
                "{{\"claims\":{{}},\"id\":\"{c}\",\"kind\":\"decision\",\"rationale\":\"rationale/c.md\",\"title\":\"C\",\"type\":\"text\"}}\n"
            ),
        )
        .expect("rewrite c with rationale");
        let (view, mut cx) = stage2_window!(cx, store);
        view.update(cx, |view, cx| view.expand_all(cx));

        view.update(cx, |view, cx| {
            view.select(a.clone(), cx);
            view.select_toggle(c.clone(), cx);
        });
        view.read_with(cx, |view: &super::AppView, _| {
            assert_eq!(view.selected_ids(), vec![a.clone(), c.clone()]);
            assert!(
                view.prose.as_deref().is_some_and(|text| text.contains("c prose")),
                "fixture: the selected primary carries prose: {:?}",
                view.prose
            );
        });

        // Escape clears primary, extras, anchor and the prose extras with them.
        draw_stage2(&mut cx, 2);
        cx.update(|window, cx| window.press("escape", cx));
        view.read_with(cx, |view: &super::AppView, _| {
            assert_eq!(view.selected, None);
            assert!(view.selected_ids().is_empty());
            assert!(view.selection.extras().is_empty());
            assert_eq!(view.selection.anchor(), None);
            assert!(view.prose.is_none() && view.prose_view.is_none());
        });

        // A reload that drops the primary and its extra clears the prose extras too.
        view.update(cx, |view, cx| {
            view.select(a.clone(), cx);
            view.select_toggle(c.clone(), cx);
        });
        view.read_with(cx, |view: &super::AppView, _| {
            assert!(view.prose.is_some(), "fixture: prose loaded again");
        });
        fs::remove_file(store.root.join(".deccy/nodes").join(format!("{c}.json")))
            .expect("remove c");
        fs::remove_file(store.root.join(".deccy/nodes").join(format!("{a}.json")))
            .expect("remove a");
        let fresh = Model::load(&store.root).expect("reload without a or c");
        view.update(cx, |view, cx| view.apply_load(Ok(fresh), cx));
        view.read_with(cx, |view: &super::AppView, _| {
            assert_eq!(view.selected, None);
            assert!(view.selected_ids().is_empty());
            assert!(view.selection.extras().is_empty());
            assert_eq!(view.selection.anchor(), None);
            assert!(view.prose.is_none() && view.prose_view.is_none());
        });
    }

    #[gpui::test]
    fn stage_b1_hide_connectors_drops_a_hidden_extra_and_clears_any_hidden_anchor(
        cx: &mut gpui::TestAppContext,
    ) {
        init_stage2(cx);
        let store = Store::new();
        let fixture = selection_fixture(&store);
        let (view, mut cx) = stage2_window!(cx, store);
        view.update(cx, |view, cx| view.expand_all(cx));
        let (a, b, conn) = (fixture.a, fixture.b, fixture.conn);

        // Decision primary with a connector extra: hiding drops the extra and keeps a,
        // and clears the anchor that named the now-hidden connector.
        view.update(cx, |view, cx| {
            view.select(conn.clone(), cx);
            view.select_toggle(a.clone(), cx);
        });
        view.read_with(cx, |view: &super::AppView, _| {
            assert_eq!(view.selected.as_deref(), Some(a.as_str()));
            assert_eq!(view.selected_ids(), vec![a.clone(), conn.clone()]);
            assert_eq!(view.selection.anchor(), Some(conn.as_str()));
        });
        view.update(cx, |view, cx| view.toggle_hide_connectors(cx));
        view.read_with(cx, |view: &super::AppView, _| {
            assert_eq!(view.selected.as_deref(), Some(a.as_str()));
            assert_eq!(view.selected_ids(), vec![a.clone()]);
            assert!(view.selection.extras().is_empty());
            assert_eq!(view.selection.anchor(), None);
        });
        view.update(cx, |view, cx| view.toggle_hide_connectors(cx));

        // Anchor on a connector that is no longer selected: hiding connectors still
        // reconciles the anchor, so showing connectors again cannot resurrect a range
        // through the previously hidden connector.
        view.update(cx, |view, cx| {
            view.select(conn.clone(), cx);
            view.select_toggle(a.clone(), cx);
            view.select_toggle(conn.clone(), cx);
        });
        view.read_with(cx, |view: &super::AppView, _| {
            assert_eq!(view.selected.as_deref(), Some(a.as_str()));
            assert_eq!(view.selected_ids(), vec![a.clone()]);
            assert_eq!(view.selection.anchor(), Some(conn.as_str()));
        });
        view.update(cx, |view, cx| view.toggle_hide_connectors(cx));
        view.read_with(cx, |view: &super::AppView, _| {
            assert_eq!(view.selected.as_deref(), Some(a.as_str()));
            assert_eq!(view.selected_ids(), vec![a.clone()]);
            assert_eq!(
                view.selection.anchor(),
                None,
                "hiding connectors must clear a hidden anchor even when no selected node is a connector"
            );
        });
        view.update(cx, |view, cx| view.toggle_hide_connectors(cx));
        view.update(cx, |view, cx| view.select_extend(b.clone(), cx));
        view.read_with(cx, |view: &super::AppView, _| {
            assert_eq!(view.selected.as_deref(), Some(b.as_str()));
            assert_eq!(
                view.selected_ids(),
                vec![a.clone(), b.clone()],
                "a hidden anchor must not resurrect a range through the connector"
            );
        });
    }

    #[test]
    fn stage_b1_escape_and_hide_connectors_source_accepts_selection_clear_helpers() {
        let source = production_source("view.rs");
        let on_key = function_source(&source, "fn on_key(");
        let escape = on_key.find("Intent::Escape =>").expect("Escape arm in on_key");
        let arm = &on_key[escape..];
        let deselect = arm
            .find("self.selected = None")
            .or_else(|| arm.find("clear_selection("))
            .expect("Escape must clear the selection (primary and extras)");
        let filters = arm.find("filters_open").expect("Escape checks filters first");
        assert!(filters < deselect, "filters still close before selection clears: {arm:?}");

        let toggle = function_source(&source, "fn toggle_hide_connectors(");
        assert!(
            toggle.contains("Connector") && toggle.contains("hide_connectors"),
            "toggle_hide_connectors must still identify hidden connectors: {toggle:?}"
        );
        assert!(
            toggle.contains("selected = None")
                || toggle.contains("clear_selection(")
                || toggle.contains("retain(")
                || toggle.contains("drop_hidden"),
            "toggle_hide_connectors must reconcile the selection when hiding connectors: {toggle:?}"
        );
    }

}

#[cfg(test)]
mod keymap_tests {
    use gpui::Modifiers;

    // Deliberately targeted: `use super::*` imports gpui's `test` macro in this binary crate.
    use super::{intent, next_in_order, Intent};

    fn mods(platform: bool, control: bool, alt: bool, shift: bool) -> Modifiers {
        Modifiers {
            control,
            alt,
            shift,
            platform,
            function: false,
        }
    }

    fn order(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| value.to_string()).collect()
    }

    #[test]
    fn normal_mode_intents_for_every_key() {
        let plain = mods(false, false, false, false);
        let cases = [
            ("/", Some(Intent::Search)),
            ("escape", Some(Intent::Escape)),
            ("j", Some(Intent::Next)),
            ("down", Some(Intent::Next)),
            ("k", Some(Intent::Prev)),
            ("up", Some(Intent::Prev)),
            ("f", Some(Intent::Fit)),
            ("r", Some(Intent::Reload)),
            ("v", Some(Intent::Validate)),
            ("enter", Some(Intent::Enter)),
            ("c", Some(Intent::ToggleConflicts)),
            ("x", None),
        ];
        for (key, expected) in cases {
            assert_eq!(
                intent(&plain, key, false),
                expected,
                "normal-mode key {key:?}"
            );
        }
    }

    #[test]
    fn search_mode_only_escape_and_enter_are_intents() {
        let plain = mods(false, false, false, false);
        let cases = [
            ("escape", Some(Intent::Escape)),
            ("enter", Some(Intent::Enter)),
            ("j", None),
            ("k", None),
            ("down", None),
            ("up", None),
            ("/", None),
            ("f", None),
            ("r", None),
            ("v", None),
            ("backspace", None),
            ("c", None),
            ("a", None),
            ("beta", None),
            ("space", None),
        ];
        for (key, expected) in cases {
            assert_eq!(
                intent(&plain, key, true),
                expected,
                "search-mode key {key:?}"
            );
        }
    }

    #[test]
    fn platform_shortcuts_work_in_both_modes_and_other_mods_are_ignored() {
        let platform = mods(true, false, false, false);
        let platform_shift = mods(true, false, false, true);
        let control = mods(false, true, false, false);
        let alt = mods(false, false, true, false);
        for search_active in [false, true] {
            assert_eq!(intent(&platform, "c", search_active), Some(Intent::Copy));
            assert_eq!(intent(&platform, "q", search_active), Some(Intent::Quit));
            assert_eq!(intent(&platform, "x", search_active), None);
            assert_eq!(
                intent(&platform_shift, "c", search_active),
                Some(Intent::Copy),
                "shift does not cancel cmd-c"
            );
            assert_eq!(intent(&control, "j", search_active), None, "ctrl-j is not Next");
            assert_eq!(intent(&control, "c", search_active), None, "ctrl-c is not Copy");
            assert_eq!(intent(&alt, "f", search_active), None, "alt-f is not Fit");
        }
    }

    #[test]
    fn next_in_order_wraps_and_handles_empty_or_unknown_selection() {
        assert_eq!(next_in_order(&[], None, true), None, "empty forward");
        assert_eq!(next_in_order(&[], Some("a"), false), None, "empty backward");

        let items = order(&["a", "b", "c"]);
        assert_eq!(next_in_order(&items, None, true), Some("a".into()));
        assert_eq!(next_in_order(&items, None, false), Some("c".into()));
        assert_eq!(next_in_order(&items, Some("b"), true), Some("c".into()));
        assert_eq!(next_in_order(&items, Some("b"), false), Some("a".into()));
        assert_eq!(next_in_order(&items, Some("c"), true), Some("a".into()), "wrap forward");
        assert_eq!(next_in_order(&items, Some("a"), false), Some("c".into()), "wrap backward");
        assert_eq!(next_in_order(&items, Some("missing"), true), Some("a".into()));
        assert_eq!(next_in_order(&items, Some("missing"), false), Some("c".into()));

        let single = order(&["solo"]);
        assert_eq!(next_in_order(&single, Some("solo"), true), Some("solo".into()));
        assert_eq!(next_in_order(&single, Some("solo"), false), Some("solo".into()));
        assert_eq!(next_in_order(&single, Some("other"), true), Some("solo".into()));
    }

    /// `d` is a graph-mode intent only: search keeps the key, and no modifier spelling
    /// may reach the diff toggle.
    #[test]
    fn d_is_the_diff_intent_in_graph_mode_only() {
        let plain = mods(false, false, false, false);
        let control = mods(false, true, false, false);
        let alt = mods(false, false, true, false);
        let platform = mods(true, false, false, false);

        assert_eq!(
            intent(&plain, "d", false),
            Some(Intent::ToggleDiff),
            "graph-mode d must toggle diff mode"
        );
        assert_eq!(
            intent(&plain, "d", true),
            None,
            "the search field keeps d while it is active"
        );
        assert_eq!(
            intent(&control, "d", false),
            None,
            "ctrl-d is not the diff intent"
        );
        assert_eq!(
            intent(&control, "d", true),
            None,
            "ctrl-d is not the diff intent"
        );
        assert_eq!(
            intent(&alt, "d", false),
            None,
            "alt-d is not the diff intent"
        );
        assert_eq!(
            intent(&alt, "d", true),
            None,
            "alt-d is not the diff intent"
        );
        assert_eq!(
            intent(&platform, "d", false),
            None,
            "cmd-d is not the diff intent"
        );
        assert_eq!(
            intent(&platform, "d", true),
            None,
            "cmd-d is not the diff intent"
        );
    }
}
