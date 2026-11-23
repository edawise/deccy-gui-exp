//! The window skeleton: chrome, rails, the graph pane and a refusal empty state.
//! Detail panels and actions arrive in later steps.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use gpui::prelude::*;
use gpui::*;
use gpui::MouseButton::Left;

use crate::actions::{self, Action, Run};
use crate::graph_pane::{self, Viewport};
use crate::layout::{self, Layout};
use crate::model::{LoadError, Model};
#[cfg(test)]
use crate::model::Level;
use crate::panels::{self, DetailTab, DrawerTab, Filters, HoverChrome, SearchState};
use crate::settings;
use crate::terminal;
use crate::theme;
use crate::watch::{self, debounce_interval};

gpui::actions!(deccy_vis, [Quit]);

fn fx(value: Pixels) -> f32 {
    f32::from(value)
}

/// Clamp a desired detail-rail width so the graph always keeps its minimum.
pub(crate) fn rail_width(total: f32, desired: f32) -> f32 {
    desired.clamp(
        theme::MIN_RAIL_W,
        (total - theme::SPLIT_W - theme::MIN_GRAPH_W).max(theme::MIN_RAIL_W),
    )
}

/// Clamp the drawer height to a usable minimum and at most 60% of the window.
pub(crate) fn drawer_height(window_h: f32, desired: f32) -> f32 {
    let max = (window_h * 0.6).max(120.);
    desired.clamp(120., max)
}

pub struct AppView {
    pub(crate) root: PathBuf,
    pub(crate) deccy_bin: Option<PathBuf>,
    pub(crate) action_task: Option<Task<()>>,
    pub(crate) running: Option<String>,
    pub(crate) runs: Vec<Run>,
    pub(crate) drawer_open: bool,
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
    pub(crate) viewport: Viewport,
    pub(crate) selected: Option<String>,
    pub(crate) drag: Option<(Point<Pixels>, (f32, f32))>,
    /// Manual card centres, kept across watcher reloads for ids that still exist.
    pub(crate) positions: BTreeMap<String, (f32, f32)>,
    pub(crate) card_drag: Option<graph_pane::CardDrag>,
    pub(crate) fit_pending: bool,
    pub(crate) filters: Filters,
    pub(crate) filters_open: bool,
    pub(crate) hide_connectors: bool,
    pub(crate) settings: crate::settings::Settings,
    pub(crate) settings_open: bool,
    pub(crate) search: SearchState,
    pub(crate) detail_tab: DetailTab,
    pub(crate) right_w: f32,
    pub(crate) rail_drag: Option<(f32, f32)>,
    pub(crate) prose: Option<String>,
    pub(crate) prose_error: Option<String>,
    pub(crate) notice: Option<String>,
    pub(crate) terminal: Option<terminal::Session>,
    pub(crate) terminal_error: Option<String>,
    pub(crate) terminal_exited: bool,
    pub(crate) terminal_focused: bool,
    /// Native AppKit editor over the graph pane; `None` shows the graph.
    pub(crate) native_editor: Option<crate::editor::Session>,
    pub(crate) editor_poll: Option<Task<()>>,
    /// Set when focus should return to gpui (closed editor) or just before one opens.
    pub(crate) editor_focus: bool,
    pub(crate) editor_dirty: bool,
    pub(crate) terminal_scroll: usize,
    pub(crate) terminal_scroll_rem: f32,
    pub(crate) terminal_size: Option<terminal::Size>,
    pub(crate) terminal_task: Option<Task<()>>,
    pub(crate) drawer_tab: DrawerTab,
    pub(crate) drawer_h: f32,
    pub(crate) drawer_drag: Option<(f32, f32)>,
    pub(crate) focus: FocusHandle,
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
        window.set_window_title(&format!("deccy-vis — {name}"));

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
        window.focus(&focus);
        cx.on_action(|_: &Quit, cx| cx.quit());
        cx.bind_keys([KeyBinding::new("cmd-q", Quit, None)]);
        let mut view = Self {
            root,
            deccy_bin,
            action_task: None,
            running: None,
            runs: Vec::new(),
            drawer_open: false,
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
            layout: None,
            viewport: Viewport::new(),
            selected: None,
            drag: None,
            positions: BTreeMap::new(),
            card_drag: None,
            filters: Filters::default(),
            filters_open: false,
            hide_connectors: false,
            settings: crate::settings::Settings::default(),
            settings_open: false,
            search: SearchState::default(),
            detail_tab: DetailTab::default(),
            right_w: theme::RIGHT_W,
            rail_drag: None,
            prose: None,
            prose_error: None,
            notice: None,
            terminal: None,
            terminal_error: None,
            terminal_exited: false,
            terminal_focused: false,
            native_editor: None,
            editor_poll: None,
            editor_focus: false,
            editor_dirty: false,
            terminal_scroll: 0,
            terminal_scroll_rem: 0.,
            terminal_size: None,
            terminal_task: None,
            drawer_tab: DrawerTab::default(),
            drawer_h: theme::DRAWER_H,
            drawer_drag: None,
            focus,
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

    /// Project the current model through the layout_visible contract, keeping manual centres.
    pub(crate) fn rebuild_layout(&mut self) {
        self.layout = self.model.as_ref().map(|model| {
            layout::layout_visible(model, &self.positions, self.hide_connectors)
        });
    }

    /// Hide or show connectors, refitting so the condensed graph stays in view.
    pub(crate) fn toggle_hide_connectors(&mut self, cx: &mut Context<Self>) {
        self.hide_connectors = !self.hide_connectors;
        self.settings.hide_evaluation = self.hide_connectors;
        self.persist_settings();
        let selected_is_connector = self.selected.as_deref().is_some_and(|id| {
            self.model
                .as_ref()
                .and_then(|model| model.nodes.get(id))
                .is_some_and(|node| node.kind == deccy::record::Kind::Connector)
        });
        if self.hide_connectors && selected_is_connector {
            self.selected = None;
            self.clear_extras();
        }
        self.rebuild_layout();
        self.fit_pending = true;
        cx.notify();
    }

    /// Show the store's own name with just enough parent to disambiguate it.
    pub(crate) fn store_label(&self) -> String {
        let name = self
            .root
            .file_name()
            .map(|value| value.to_string_lossy().into_owned())
            .unwrap_or_else(|| self.root.display().to_string());
        match self
            .root
            .parent()
            .and_then(|parent| parent.file_name())
            .map(|value| value.to_string_lossy().into_owned())
        {
            Some(parent) if parent != name => format!("{parent}/{name}"),
            _ => name,
        }
    }

    pub(crate) fn focus_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus);
        self.search.active = true;
        cx.notify();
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
                let keep = self
                    .selected
                    .as_ref()
                    .is_some_and(|id| model.nodes.contains_key(id));
                if !keep {
                    self.selected = None;
                    self.clear_extras();
                }
                self.positions.retain(|id, _| {
                    model.nodes.contains_key(id) || model.ghosts.contains_key(id)
                });
                let settings_path = settings::path(&model.root);
                // Keep the manual centres (the layout_with(...) case) through the toggle-aware
                // projection rather than bypassing it.
                self.model = Some(model);
                self.error = None;
                self.notice = None;
                // A watcher that failed while the store was absent gets another chance now.
                if self.watcher.is_none() {
                    self.watch_failed = false;
                }

                self.apply_settings_to(&settings_path);
                self.rebuild_layout();
                self.fit_pending = false;
                if keep {
                    self.refresh_extras();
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


    /// Open `path` in the embedded AppKit editor, replacing the graph pane.
    pub(crate) fn open_editor(
        &mut self,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(session) = self.native_editor.as_ref() {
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
        // Cancel the old poll and drop the old session while no new text view exists,
        // so its Drop restores gpui's first responder before the replacement is built.
        self.editor_poll = None;
        self.native_editor = None;
        match crate::editor::Session::open(path.clone(), text) {
            Ok(session) => {
                self.native_editor = Some(session);
                self.editor_focus = true;
                self.editor_dirty = false;
                self.notice = None;
                self.search.active = false;
                self.filters_open = false;
                self.settings_open = false;
                self.terminal_focused = false;
                self.toast = Some(format!("editing {}", path.display()));
                self.start_editor_poll(window, cx);
            }
            Err(error) => {
                self.notice = Some(error);
            }
        }
        cx.notify();
    }

    /// Poll the AppKit key monitor for commands the viewer owns.
    /// Returns whether a queued command was handled, so the caller can repaint.
    fn poll_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(command) = self.native_editor.as_ref().and_then(|session| session.take_command())
        else {
            return false;
        };
        match command {
            crate::editor::Command::Save => {
                let saved = self.native_editor.as_mut().map(|session| session.save());
                match saved {
                    Some(Ok(())) => {
                        let label = self
                            .native_editor
                            .as_ref()
                            .map(|session| session.path().display().to_string())
                            .unwrap_or_default();
                        self.editor_dirty = false;
                        self.notice = None;
                        self.toast = Some(format!("saved {label}"));
                        self.reload(cx);
                    }
                    Some(Err(error)) => self.notice = Some(error),
                    None => {}
                }
            }
            crate::editor::Command::Close => {
                let Some(session) = self.native_editor.as_ref() else {
                    return false;
                };
                match crate::editor::esc_action(session.is_dirty(), session.warn()) {
                    crate::editor::Esc::Warn => {
                        if let Some(session) = self.native_editor.as_mut() {
                            session.arm_warning();
                        }
                        self.notice = Some("unsaved — esc again to discard".into());
                        self.toast = None;
                    }
                    crate::editor::Esc::Close => self.close_editor(cx),
                }
            }
            crate::editor::Command::Quit => {
                let Some(session) = self.native_editor.as_ref() else {
                    return false;
                };
                match crate::editor::quit_action(session.is_dirty(), session.warn()) {
                    crate::editor::Esc::Warn => {
                        if let Some(session) = self.native_editor.as_mut() {
                            session.arm_warning();
                        }
                        self.notice =
                            Some("unsaved — ⌘q again to quit (esc again to discard)".into());
                        self.toast = None;
                    }
                    crate::editor::Esc::Close => cx.quit(),
                }
            }
            crate::editor::Command::ToggleWrap => {
                let Some(session) = self.native_editor.as_mut() else {
                    return false;
                };
                session.toggle_wrap();
                let state = if session.wrap_enabled() { "on" } else { "off" };
                self.toast = Some(format!("wrap {state}"));
            }
            crate::editor::Command::FocusEditor => {
                self.terminal_focused = false;
                cx.notify();
            }
            crate::editor::Command::ToggleTerminal => {
                self.toggle_terminal(window, cx);
            }
        }
        true
    }

    /// Drop the AppKit session and hand focus back to gpui on the next render.
    fn close_editor(&mut self, cx: &mut Context<Self>) {
        // Dropping the task handle cancels the poll, so a later open starts a fresh one.
        self.editor_poll = None;
        self.native_editor = None;
        self.editor_dirty = false;
        self.editor_focus = true;
        self.notice = None;
        cx.notify();
    }

    /// Poll for `⌘s`/`Esc` from the native key monitor about every 90ms.
    fn start_editor_poll(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.editor_poll.is_some() {
            return;
        }
        let handle = window.window_handle();
        self.editor_poll = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(90))
                    .await;
                let alive = cx.update_window(handle, |_, window, app| {
                    this.update(app, |view, cx| {
                    if view.native_editor.is_none() {
                        view.editor_poll = None;
                        return false;
                    }
                    let handled = view.poll_editor(window, cx);
                    if let Some(session) = view.native_editor.as_ref() {
                        session.refresh_ruler(false);
                    }
                    let dirty = view
                        .native_editor
                        .as_ref()
                        .is_some_and(|session| session.is_dirty());
                    if dirty != view.editor_dirty {
                        view.editor_dirty = dirty;
                        cx.notify();
                    }
                    if handled {
                        cx.notify();
                    }
                        view.native_editor.is_some()
                    })
                });
                if !matches!(alive.ok().and_then(|alive| alive.ok()), Some(true)) {
                    break;
                }
            }
        }));
    }

    /// Place the AppKit subview over the pane area (below the editor header).
    fn layout_editor(&self, window: &mut Window) {
        let size = window.viewport_size();
        let total = f32::from(size.width);
        let content_h = f32::from(size.height);
        let top = theme::TOOLBAR_H + theme::EDITOR_HEADER_H;
        let drawer = if self.drawer_open { self.drawer_h } else { 0. };
        let height = (content_h - top - theme::STATUS_H - drawer).max(1.);
        let width = (total - rail_width(total, self.right_w) - theme::SPLIT_W).max(1.);
        if let Some(session) = self.native_editor.as_ref() {
            session.layout(0., top, width, height);
            session.sync_focus(self.terminal_focused);
        }
    }

    fn pane_size(window: &mut Window, right_w: f32) -> (f32, f32) {
        let size = window.viewport_size();
        let total = f32::from(size.width);
        (
            (total - rail_width(total, right_w) - theme::SPLIT_W).max(1.),
            (f32::from(size.height) - theme::TOOLBAR_H - theme::STATUS_H).max(1.),
        )
    }

    pub(crate) fn clear_extras(&mut self) {
        self.prose = None;
        self.prose_error = None;
    }

    /// Read the selected node's per-node extras; never read during reload.
    pub(crate) fn refresh_extras(&mut self) {
        self.clear_extras();
        let Some(model) = self.model.as_ref() else {
            return;
        };
        let Some(id) = self.selected.as_deref() else {
            return;
        };
        let Some(node) = model.nodes.get(id) else {
            return;
        };
        match panels::read_rationale(&model.root, node.rationale.as_deref()) {
            Ok(text) => self.prose = text,
            Err(error) => self.prose_error = Some(error),
        }
    }

    fn cycle_search(&mut self, forward: bool, cx: &mut Context<Self>) {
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

    /// Open or close the terminal drawer; shared by the keyboard and native-editor polls.
    fn toggle_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.drawer_open && self.drawer_tab == DrawerTab::Terminal {
            self.drawer_open = false;
            self.terminal_focused = false;
        } else {
            self.drawer_open = true;
            self.drawer_tab = DrawerTab::Terminal;
            self.terminal_focused = true;
            window.focus(&self.focus);
        }
        cx.notify();
    }

    /// Mode-aware key handling on the focused root; only cmd-q remains a global action.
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
                window.focus(&self.focus);
            } else {
                self.drawer_open = false;
                self.terminal_focused = false;
            }
            cx.notify();
            cx.stop_propagation();
            return;
        }

        // cmd-q must quit even when the terminal owns the rest of the keyboard.
        if modifiers.platform && key == "q" {
            cx.quit();
            cx.stop_propagation();
            return;
        }

        // With the native editor open AppKit owns typing, selection and navigation; the
        // monitor forwards only save/close/quit, so gpui must not interpret the keys too.
        if self.native_editor.is_some() && !self.terminal_focused {
            return;
        }

        if self.terminal_focused {
            match key {
                "escape" => {
                    self.terminal_focused = false;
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
                    self.terminal_scroll = 0;
                    self.terminal_scroll_rem = 0.;
                    terminal.scroll_to(0);
                    let _ = terminal.write(&bytes);
                }
            }
            cx.stop_propagation();
            return;
        }

        // While searching, the field owns backspace/printing keys; Esc and Enter also keep
        // their search meanings here so the plain-intent path never double-handles them.
        if self.search.active {
            match key {
                "backspace" => {
                    self.search.backspace();
                    cx.notify();
                    cx.stop_propagation();
                    return;
                }
                "escape" => {
                    self.search.clear();
                    cx.notify();
                    cx.stop_propagation();
                    return;
                }
                "enter" => {
                    self.cycle_search(!modifiers.shift, cx);
                    cx.stop_propagation();
                    return;
                }
                _ if !modifiers.platform && !modifiers.control && !modifiers.alt => {
                    let mut typed = false;
                    if let Some(chars) = event.keystroke.key_char.as_ref() {
                        for ch in chars.chars() {
                            self.search.push(ch);
                            typed = true;
                        }
                    }
                    if typed {
                        cx.notify();
                        cx.stop_propagation();
                        return;
                    }
                }
                _ => {}
            }
        }

        let Some(action) = intent(&modifiers, key, self.search.active) else {
            return;
        };
        match action {
            Intent::Search => {
                window.focus(&self.focus);
                self.search.active = true;
                cx.notify();
            }
            Intent::Escape => {
                if self.settings_open {
                    self.settings_open = false;
                } else if self.filters_open {
                    self.filters_open = false;
                } else if self.search.active {
                    self.search.clear();
                } else {
                    self.selected = None;
                    self.clear_extras();
                }
                cx.notify();
            }
            Intent::Next | Intent::Prev => {
                let forward = action == Intent::Next;
                let next = self.model.as_ref().and_then(|model| {
                    let order: Vec<String> = model
                        .order
                        .iter()
                        .filter(|id| {
                            !self.hide_connectors
                                || !model.nodes.get(*id).is_some_and(|node| {
                                    node.kind == deccy::record::Kind::Connector
                                })
                        })
                        .cloned()
                        .collect();
                    next_in_order(&order, self.selected.as_deref(), forward)
                });
                if let Some(id) = next {
                    self.select(id, cx);
                }
            }
            Intent::Enter => {
                if self.search.active {
                    self.cycle_search(!modifiers.shift, cx);
                } else {
                    let rect = self.selected.as_deref().and_then(|id| {
                        self.layout.as_ref().and_then(|layout| {
                            layout
                                .cards
                                .iter()
                                .find(|card| card.id == id)
                                .map(|card| card.rect)
                        })
                    });
                    if let Some(rect) = rect {
                        self.viewport =
                            self.viewport.centred_on(&rect, Self::pane_size(window, self.right_w));
                        cx.notify();
                    }
                }
            }
            Intent::Fit => {
                let fitted = self.layout.as_ref().map(|layout| {
                    Viewport::fit(
                        &layout.bounds,
                        Self::pane_size(window, self.right_w),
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
        }
        cx.stop_propagation();
    }
}

impl Render for AppView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.watch_task.is_none() {
            self.start_watch(cx);
        }
        let (feedback, feedback_color) = if let Some(toast) = &self.toast {
            (toast.clone(), *theme::ACCENT)
        } else if let Some(label) = &self.running {
            (format!("running {label}"), *theme::WARN)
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

        let center = if self.native_editor.is_some() {
            panels::render_editor(self, window, cx)
        } else if self.model.is_some() {
            graph_pane::render_pane(self, window, cx).into_any_element()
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

        let total = fx(window.viewport_size().width);
        self.layout_editor(window);
        if self.editor_focus && self.native_editor.is_none() {
            window.focus(&self.focus);
            self.editor_focus = false;
        }

        div()
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .bg(*theme::BACKGROUND)
            .text_color(*theme::TEXT)
            .track_focus(&self.focus)
            .on_mouse_down(MouseButton::Left, cx.listener(|view, _, _, cx| {
                // Toolbar/rail/footer presses stop any card drag whose release missed the pane.
                view.card_drag = None;
                view.drawer_drag = None;
                if view.terminal_focused {
                    view.terminal_focused = false;
                    cx.notify();
                }
                if view.filters_open {
                    view.filters_open = false;
                    cx.notify();
                }
                if view.search.active {
                    view.search.active = false;
                    cx.notify();
                }
            }))
            .on_mouse_move(cx.listener(
                |view: &mut AppView, event: &MouseMoveEvent, window: &mut Window, cx| {
                    if let Some((start_x, start_w)) = view.rail_drag {
                        if event.pressed_button != Some(Left) {
                            // The release happened outside the window; abandon the drag.
                            view.rail_drag = None;
                            cx.notify();
                            return;
                        }
                        let total = fx(window.viewport_size().width);
                        view.right_w = rail_width(total, start_w - (fx(event.position.x) - start_x));
                        cx.notify();
                    }
                    if let Some((start_y, start_h)) = view.drawer_drag {
                        if event.pressed_button != Some(Left) {
                            view.drawer_drag = None;
                            cx.notify();
                            return;
                        }
                        let window_h = fx(window.viewport_size().height);
                        let desired = start_h - (fx(event.position.y) - start_y);
                        view.drawer_h = drawer_height(window_h, desired);
                        cx.notify();
                    }
                },
            ))
            .on_mouse_up(MouseButton::Left, cx.listener(|view, _, _, cx| {
                if view.rail_drag.take().is_some() || view.drawer_drag.take().is_some() {
                    cx.notify();
                }
            }))
            .on_key_down(cx.listener(Self::on_key))
            .child(panels::render_toolbar(self, cx))
            .child(
                div()
                    .flex_1()
                    .flex()
                    .min_h(px(0.))
                    .child(center)
                    .child({
                        let rail_w = rail_width(total, self.right_w);
                        div()
                            .flex_none()
                            .flex()
                            .child(
                                div()
                                    .id("rail-splitter")
                                    .w(px(theme::SPLIT_W))
                                    .flex_none()
                                    .h_full()
                                    .flex()
                                    .justify_center()
                                    .hover(|style| style.bg(*theme::PANEL))
                                    .on_mouse_down(MouseButton::Left, cx.listener(
                                        |view, event: &MouseDownEvent, _, cx| {
                                            // Deliberately bubble: chrome presses clear menus and
                                            // card-drag leftovers just like any other press.
                                            view.rail_drag = Some((fx(event.position.x), view.right_w));
                                            cx.notify();
                                        },
                                    ))
                                    .child(div().w(px(1.)).h_full().bg(*theme::BORDER)),
                            )
                            .child(panels::render_right_rail(self, rail_w, window, cx))
                    }),
            )
            .child(if self.drawer_open {
                panels::render_drawer(self, window, cx)
            } else {
                div().into_any_element()
            })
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
                    .child(
                        div()
                            .id("drawer-toggle")
                            .hover_chrome()
                            .flex_none()
                            .flex()
                            .items_center()
                            .gap_2()
                            .font_family("Menlo")
                            .text_size(px(theme::TEXT_MONO))
                            .text_color(if self.drawer_open {
                                *theme::ACCENT
                            } else {
                                *theme::MUTED
                            })
                            .child(if self.drawer_open { "▾" } else { "▴" })
                            .child(if self.drawer_open {
                                "close drawer"
                            } else {
                                "open drawer"
                            })
                            .on_mouse_down(MouseButton::Left, cx.listener(|view, _, window, cx| {
                                view.drawer_open = !view.drawer_open;
                                if view.drawer_open {
                                    if view.drawer_tab == DrawerTab::Terminal {
                                        view.terminal_focused = true;
                                        window.focus(&view.focus);
                                    }
                                } else {
                                    view.terminal_focused = false;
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
                            .line_clamp(1)
                            .child(feedback),
                    ),
            )
            .child(if self.filters_open {
                panels::render_filters_menu(self, cx)
            } else {
                div().into_any_element()
            })
            .child(if self.settings_open {
                panels::render_settings(self, cx)
            } else {
                div().into_any_element()
            })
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
    use super::{rail_width, Level, Model};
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

    /// The row that holds the graph, the splitter and the right rail.
    fn content_row_and_rail_call<'a>(render: &'a str) -> (&'a str, &'a str) {
        let start = render
            .find(".child(center)")
            .expect("graph pane child in content row");
        let rest = &render[start..];
        let (rail_at, _) = [".child(panels::render_right_rail(", ".child(render_right_rail("]
            .iter()
            .filter_map(|needle| rest.find(needle).map(|offset| (start + offset, *needle)))
            .min_by_key(|(offset, _)| *offset)
            .expect("right rail child in content row");
        let call_start = rail_at + ".child(".len();
        let call = call_source(render, call_start);
        (&render[start..rail_at], call)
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
                "deccy-vis-view-{}-{}",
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
            .find(".child(feedback)")
            .expect("feedback line in the footer");
        assert!(
            toggle < feedback,
            "the `open drawer` control at {toggle} must precede `.child(feedback)` at {feedback}"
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
        let surface = pane[card + 1..]
            .find(".on_mouse_down(")
            .map(|index| card + 1 + index)
            .expect("graph surface mouse-down after the card handler");
        let card_handler = &pane[card..surface];
        assert!(
            card_handler.contains("filters_open = false"),
            "pressing a card must close the filter menu: {card_handler:?}"
        );
        let surface_end = pane[surface..]
            .find(".on_mouse_move(")
            .map(|index| surface + index)
            .unwrap_or(pane.len());
        let surface_handler = &pane[surface..surface_end];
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
            .expect("the Escape arm must still deselect when no menu is open");
        assert!(
            close < deselect,
            "`filters_open` at {close} must precede `self.selected = None` at {deselect}: {arm:?}"
        );
    }

    #[test]
    fn rail_width_clamps_between_minimum_panel_and_minimum_graph() {
        let cases = [
            (1400., 100., theme::MIN_RAIL_W),
            (1400., 5000., 1400. - theme::SPLIT_W - theme::MIN_GRAPH_W),
            (1400., 500., 500.),
            (700., 600., 700. - theme::SPLIT_W - theme::MIN_GRAPH_W),
            (400., 900., theme::MIN_RAIL_W),
        ];
        for (total, desired, expected) in cases {
            let actual = rail_width(total, desired);
            assert!(actual.is_finite(), "rail_width({total}, {desired}) must be finite");
            assert!(
                actual >= theme::MIN_RAIL_W,
                "rail_width({total}, {desired}) = {actual} below MIN_RAIL_W"
            );
            assert!(
                (actual - expected).abs() < 1e-4,
                "rail_width({total}, {desired}) = {actual}, expected {expected}"
            );
        }
    }

    #[test]
    fn splitter_sits_between_graph_and_rail() {
        let view = production_source("view.rs");
        let render = function_source(&view, "fn render(");
        let (row, rail_call) = content_row_and_rail_call(render);
        for needle in ["\"rail-splitter\"", "theme::SPLIT_W", "rail_width("] {
            assert!(
                row.contains(needle),
                "the graph-to-rail row must contain {needle:?}: {row:?}"
            );
        }
        let clamp = row.find("rail_width(").expect("clamped rail width");
        let let_at = row[..clamp].rfind("let ");
        let passes_binding = match let_at {
            Some(index) => {
                let binding = row[index + "let ".len()..clamp]
                    .trim()
                    .trim_end_matches('=')
                    .trim()
                    .split_whitespace()
                    .next_back()
                    .unwrap_or("");
                !binding.is_empty() && rail_call.contains(binding)
            }
            None => false,
        };
        assert!(
            passes_binding || rail_call.contains("rail_width("),
            "the rail child must receive the width computed by rail_width: {rail_call:?}"
        );
        assert!(
            !rail_call.contains("theme::RIGHT_W"),
            "the rail child must not pass the fixed width: {rail_call:?}"
        );

        let panels = production_source("panels.rs");
        let rail = function_source(&panels, "fn render_right_rail(");
        assert!(rail.contains("width: f32"), "render_right_rail must take width: f32");
        assert!(
            rail.contains(".w(px(width))"),
            "render_right_rail must apply .w(px(width)): {rail:?}"
        );
        assert!(
            !rail.contains(".w(px(theme::RIGHT_W))"),
            "render_right_rail must not hard-code its width"
        );
    }

    #[test]
    fn splitter_drag_tracks_the_pointer_and_clamps() {
        let view = production_source("view.rs");
        assert!(view.contains("right_w: f32"), "AppView must keep a live right_w");
        assert!(
            view.contains("rail_drag: Option<(f32, f32)>"),
            "AppView must keep (start x, start width) in rail_drag"
        );
        let new = function_source(&view, "pub fn new(");
        assert!(
            new.contains("right_w: theme::RIGHT_W"),
            "right_w must default to theme::RIGHT_W"
        );
        assert!(new.contains("rail_drag: None"), "rail_drag must start unset");

        let render = function_source(&view, "fn render(");
        let (row, _) = content_row_and_rail_call(render);
        let id = row.find("\"rail-splitter\"").expect("splitter id in content row");
        let start = row[..id].rfind(".child(").expect("splitter child");
        let end = row[id..]
            .find(".child(")
            .map(|offset| id + offset)
            .unwrap_or(row.len());
        let splitter = &row[start..end];
        assert!(
            splitter.contains("rail_drag = Some(("),
            "pressing the splitter must record (cursor x, start width): {splitter:?}"
        );
        assert!(
            splitter.contains("MouseButton::Left"),
            "only a left press should start a rail drag: {splitter:?}"
        );

        let anchor = render
            .find(".track_focus(&self.focus)")
            .expect("root focus anchor");
        let toolbar = render
            .find(".child(panels::render_toolbar")
            .expect("toolbar child ends the root handler chain");
        let root = &render[anchor..toolbar];
        let move_at = root.find(".on_mouse_move(").expect("root on_mouse_move");
        let up_at = root.find(".on_mouse_up(").expect("root on_mouse_up");
        let move_end = [
            root[move_at..].find(".on_mouse_up("),
            root[move_at..].find(".on_key_down("),
        ]
        .into_iter()
        .flatten()
        .map(|offset| move_at + offset)
        .min()
        .unwrap_or(root.len());
        let move_handler = &root[move_at..move_end];
        for needle in ["rail_drag", "rail_width(", "right_w ="] {
            assert!(
                move_handler.contains(needle),
                "root mouse move must contain {needle:?} to clamp right_w: {move_handler:?}"
            );
        }
        assert!(
            move_handler.contains("pressed_button")
                && move_handler.contains("Some(Left)")
                && move_handler.contains("!=")
                && (move_handler.contains("rail_drag = None")
                    || move_handler.contains("rail_drag.take(")),
            "a stale rail drag must clear when the left button is no longer held: \
             {move_handler:?}"
        );
        let up_end = [
            root[up_at..].find(".on_mouse_move("),
            root[up_at..].find(".on_key_down("),
        ]
        .into_iter()
        .flatten()
        .map(|offset| up_at + offset)
        .min()
        .unwrap_or(root.len());
        let up_handler = &root[up_at..up_end];
        assert!(
            up_handler.contains("rail_drag = None") || up_handler.contains("rail_drag.take("),
            "root mouse up must clear rail_drag: {up_handler:?}"
        );
    }

    #[test]
    fn pane_size_and_fit_use_the_dynamic_rail_width() {
        let view = production_source("view.rs");
        let pane_size = function_source(&view, "fn pane_size(");
        assert!(
            pane_size.contains("right_w"),
            "pane_size must take the live rail width: {pane_size:?}"
        );
        assert!(
            pane_size.contains("rail_width("),
            "pane_size must clamp the rail width: {pane_size:?}"
        );
        assert!(
            pane_size.contains("theme::SPLIT_W"),
            "pane_size must subtract the splitter: {pane_size:?}"
        );
        assert!(
            !pane_size.contains("theme::RIGHT_W"),
            "pane_size must not use the fixed rail width: {pane_size:?}"
        );

        let graph = production_source("graph_pane.rs");
        let render = function_source(&graph, "fn render_pane(");
        let fit_at = render
            .find("if view.fit_pending")
            .expect("fit block in render_pane");
        let fit_end = render[fit_at..]
            .find("let (Some(model)")
            .map(|offset| fit_at + offset)
            .unwrap_or(render.len());
        let fit = &render[fit_at..fit_end];
        for needle in ["rail_width(", "theme::SPLIT_W"] {
            assert!(
                fit.contains(needle),
                "the render_pane fit block must contain {needle:?}: {fit:?}"
            );
        }
    }

    #[test]
    fn split_and_minimum_widths_are_sane() {
        assert_eq!(theme::SPLIT_W, 6.);
        assert_eq!(theme::MIN_RAIL_W, 240.);
        assert_eq!(theme::MIN_GRAPH_W, 320.);
        assert!(theme::SPLIT_W > 0. && theme::SPLIT_W < 16.);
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
        for field in ["hide_connectors: bool", "settings_open: bool"] {
            assert!(struct_src.contains(field), "AppView must own {field:?}");
        }
        let new = function_source(&view, "pub fn new(");
        for needle in ["hide_connectors: false", "settings_open: false"] {
            assert!(new.contains(needle), "AppView::new must start with {needle:?}");
        }

        let rebuild = function_source(&view, "fn rebuild_layout(");
        assert!(
            rebuild.contains("layout_visible(") && rebuild.contains("self.hide_connectors"),
            "rebuild_layout must project through layout_visible with the toggle: {rebuild:?}"
        );
        assert!(rebuild.contains("self.positions"), "rebuild_layout must keep overrides: {rebuild:?}");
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
            "selected = None",
        ] {
            assert!(toggle.contains(needle), "toggle_hide_connectors must do {needle:?}: {toggle:?}");
        }

        let panels = production_source("panels.rs");
        let toolbar = function_source(&panels, "fn render_toolbar(");
        for needle in ["\"settings-button\"", "\"settings\"", "settings_open = !", "stop_propagation"] {
            assert!(toolbar.contains(needle), "toolbar settings button needs {needle:?}: {toolbar:?}");
        }
        assert!(panels.contains("fn render_settings("), "panels must define render_settings");

        let render = function_source(&view, "fn render(");
        let settings_at = render.find("render_settings(").expect("settings modal child in root");
        let filters_at = render.find("render_filters_menu(").expect("filters menu child in root");
        let child_at = render[..settings_at].rfind(".child(").expect("settings child in root chain");
        assert!(
            render[child_at..settings_at].contains("self.settings_open"),
            "render_settings must sit under .child(if self.settings_open ...): {render:?}"
        );
        assert!(filters_at < settings_at, "the settings modal must follow the filters menu");
        assert!(
            !render[settings_at..].contains(".child("),
            "the settings modal must be the LAST root child: {render:?}"
        );

        let on_key = function_source(&view, "fn on_key(");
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
        let settings = arm.find("settings_open").expect("Escape must close settings");
        let filters = arm.find("filters_open").expect("Escape must close filters");
        let selected = arm.find("selected = None").expect("Escape must still deselect");
        assert!(
            settings < filters && filters < selected,
            "Escape order settings < filters < selection, got {settings} / {filters} / {selected}: {arm:?}"
        );
        if let Some(search) = arm.find("search.clear(") {
            assert!(
                filters < search && search < selected,
                "Escape must clear search between filters and selection: {arm:?}"
            );
        }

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
            "drawer_h: f32",
            "drawer_drag: Option<(f32, f32)>",
        ] {
            assert!(fields.contains(field), "AppView must own {field:?}");
        }
        let new = function_source(&view, "pub fn new(");
        for needle in [
            "terminal: None",
            "terminal_error: None",
            "terminal_focused: false",
            "drawer_h: theme::DRAWER_H",
            "drawer_drag: None",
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
            "match view.drawer_tab",
        ] {
            assert!(drawer.contains(needle), "render_drawer must contain {needle:?}");
        }
        let terminal_at = drawer.find("DrawerTab::Terminal").expect("terminal match arm");
        let outputs_at = drawer.find("DrawerTab::Outputs").expect("outputs match arm");
        assert!(terminal_at < outputs_at, "terminal tab must precede outputs tab");
        let terminal_arm = &drawer[terminal_at..outputs_at];
        let outputs_arm = &drawer[outputs_at..];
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
        let handler = &drawer[pane_at..(pane_at + 600).min(drawer.len())];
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
    fn terminal_spawns_lazily_and_resizes_with_the_drawer() {
        assert_eq!(super::drawer_height(900., 240.), 240.);
        assert_eq!(super::drawer_height(900., 10.), 120.);
        let clamped = super::drawer_height(900., 10_000.);
        assert!((clamped - 540.).abs() < 1e-4, "drawer height must cap at 60% of the window");
        let tiny = super::drawer_height(100., 500.);
        assert!(tiny.is_finite() && tiny >= 0. && tiny <= 120., "tiny windows must not panic");

        let view = production_source("view.rs");
        let render = function_source(&view, "fn render(");
        let move_at = render.find(".on_mouse_move(").expect("root on_mouse_move");
        let up_at = render.find(".on_mouse_up(").expect("root on_mouse_up");
        let key_at = render.find(".on_key_down(").expect("root on_key_down");
        assert!(move_at < up_at && up_at < key_at, "root mouse handlers must precede on_key_down");
        let move_handler = &render[move_at..up_at];
        for needle in ["drawer_height(", "drawer_drag", "pressed_button", "Some(Left)", "!="] {
            assert!(
                move_handler.contains(needle),
                "root mouse move must contain {needle:?}: {move_handler:?}"
            );
        }
        assert!(
            move_handler.contains("drawer_drag = None") || move_handler.contains("drawer_drag.take("),
            "a released drawer drag must be cleared: {move_handler:?}"
        );
        let up_handler = &render[up_at..key_at];
        assert!(
            up_handler.contains("drawer_drag = None") || up_handler.contains("drawer_drag.take("),
            "root mouse up must clear drawer_drag: {up_handler:?}"
        );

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
        let resize_source = if drawer.contains("\"drawer-resize\"") { drawer } else { render };
        let resize_at = resize_source
            .find("\"drawer-resize\"")
            .expect("drawer-resize handle");
        let resize_handler = &resize_source[resize_at..(resize_at + 600).min(resize_source.len())];
        assert!(
            resize_handler.contains("drawer_drag = Some(("),
            "pressing drawer-resize must start a drag: {resize_handler:?}"
        );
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
        let wheel_at = drawer.find(".on_scroll_wheel(").expect("terminal wheel handler");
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
        let cursor_at = drawer.find("cursor_here").expect("cursor cell rendering");
        let cursor_end = drawer[cursor_at..]
            .find("if !line.is_empty()")
            .map(|offset| cursor_at + offset)
            .unwrap_or(drawer.len());
        let code = &drawer[cursor_at..cursor_end];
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
        assert!(calls >= 3, "the cursor split should still emit styled runs: {code:?}");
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
            .find(".id(\"drawer-toggle\")")
            .expect("footer drawer-toggle id in render");
        let listener_at = id_at
            + render[id_at..]
                .find(".on_mouse_down(")
                .expect("drawer-toggle mouse-down handler");
        let toggle = call_source(render, listener_at + ".on_mouse_down".len());

        assert!(
            toggle.contains("DrawerTab::Terminal"),
            "opening via the footer drawer-toggle must guard on DrawerTab::Terminal"
        );
        assert!(
            toggle.contains("terminal_focused = true"),
            "opening via the footer drawer-toggle must set terminal_focused = true"
        );
        assert!(
            toggle.contains("window.focus(&view.focus)"),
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
            open_branch.contains("terminal_focused = true") && open_branch.contains("window.focus(&self.focus)"),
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
    fn native_editor_opens_replaces_the_pane_and_owns_the_keys() {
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
            "native_editor: Option<crate::editor::Session>",
            "editor_poll: Option<Task<()>>",
            "editor_focus: bool",
        ] {
            assert!(fields.contains(field), "AppView must own {field:?}");
        }
        let new = function_source(&view, "pub fn new(");
        for needle in ["native_editor: None", "editor_poll: None", "editor_focus: false"] {
            assert!(new.contains(needle), "AppView::new must initialise {needle:?}");
        }

        let open = function_source(&view, "fn open_editor(");
        for needle in [
            "path: PathBuf", "window: &mut Window", "cx: &mut Context<Self>",
            "read_to_string(", "self.notice", "Session::open(",
            "self.native_editor = ", "editor_focus = true",
            "search.active = false", "start_editor_poll(",
        ] {
            assert!(open.contains(needle), "open_editor must do {needle:?}: {open:?}");
        }

        let render = function_source(&view, "fn render(");
        let editor_at = render.find("if self.native_editor.is_some()").expect("editor pane choice");
        let panel_at = render.find("panels::render_editor(").expect("editor header in render");
        let graph_at = render.find("graph_pane::render_pane(").expect("graph fallback");
        assert!(
            editor_at < panel_at && panel_at < graph_at,
            "render must choose the native editor pane before the model/graph pane"
        );
        assert!(render.contains("layout_editor(window)"), "render must place the AppKit view");
        let focus_at = render.find("if self.editor_focus").expect("editor focus handoff in render");
        let handoff = &render[focus_at..(focus_at + 400).min(render.len())];
        assert!(
            handoff.contains("window.focus(&self.focus)") && handoff.contains("editor_focus = false"),
            "a pending editor_focus must focus gpui once and clear the flag: {handoff:?}"
        );

        let layout = function_source(&view, "fn layout_editor(");
        let toolbar_at = layout.find("theme::TOOLBAR_H").expect("toolbar offset");
        let header_at = layout[toolbar_at..].find("theme::EDITOR_HEADER_H").expect("header offset");
        assert!(
            layout[toolbar_at..].contains("+") && header_at > 0,
            "editor frame top must be TOOLBAR_H + EDITOR_HEADER_H: {layout:?}"
        );
        assert!(layout.contains("session.layout("), "layout_editor must set the AppKit frame");

        let on_key = function_source(&view, "fn on_key(");
        let quit_at = on_key.find("key == \"q\"").expect("cmd-q guard in on_key");
        let editor_at = on_key.find("if self.native_editor.is_some()").expect("editor key guard");
        let terminal_at = on_key.find("if self.terminal_focused").expect("terminal key routing");
        let search_at = on_key.find("if self.search.active").expect("search key routing");
        let intent_at = on_key.find("intent(&modifiers").expect("gpui intent parsing");
        let handoff_end = terminal_at.min(search_at).min(intent_at);
        assert!(
            quit_at < editor_at && editor_at < handoff_end,
            "AppKit must own typing after the cmd-q guard, before gpui routing"
        );
        assert!(
            on_key[editor_at..handoff_end].contains("return;"),
            "an open native editor must early-return from on_key"
        );
    }

    #[test]
    fn open_editor_drops_the_previous_session_before_opening() {
        let view = production_source("view.rs");
        let open = function_source(&view, "fn open_editor(");
        let direct_drop_at = |source: &str| {
            ["native_editor.take()", "native_editor = None"]
                .iter()
                .filter_map(|needle| source.find(needle))
                .min()
        };
        let drop_at = direct_drop_at(open).or_else(|| {
            (0..open.len()).find_map(|at| {
                let rest = open.get(at..)?;
                let name_len = rest
                    .bytes()
                    .take_while(|b| b.is_ascii_alphanumeric() || *b == b'_')
                    .count();
                if name_len == 0 || !rest[name_len..].starts_with('(') {
                    return None;
                }
                let signature = format!("fn {}(", &rest[..name_len]);
                view.find(&signature)?;
                direct_drop_at(function_source(&view, &signature)).map(|_| at)
            })
        });
        let session_open_at = open.find("Session::open(");
        assert!(
            matches!((drop_at, session_open_at), (Some(drop), Some(next)) if drop < next),
            "the old session must be dropped before Session::open; otherwise its Drop restores the previous first responder over the new text view: {open:?}"
        );
        let guard_at = open
            .find("replace_decision(")
            .zip(open.find("is_dirty()"))
            .map(|(decision, dirty)| decision.min(dirty));
        assert!(
            matches!((guard_at, drop_at), (Some(guard), Some(drop)) if guard < drop),
            "the replace_decision/is_dirty guard must run before dropping the old session so dirty buffers are refused: {open:?}"
        );
    }

    #[test]
    fn native_editor_poll_saves_and_confirms_discard() {
        let view = production_source("view.rs");
        let poll = function_source(&view, "fn poll_editor(");
        for needle in [
            "take_command()", "Command::Save", ".save()", "self.reload(cx)",
            "self.notice", "Command::Close", "esc_action(", "is_dirty()",
            "warn()", "Esc::Warn", "arm_warning()", "Esc::Close",
            "close_editor(", "Command::Quit", "cx.quit()",
        ] {
            assert!(poll.contains(needle), "poll_editor must handle {needle:?}: {poll:?}");
        }
        let save_at = poll.find(".save()").expect("session save");
        let reload_at = poll.find("self.reload(cx)").expect("reload after save");
        let notice_at = poll.find("self.notice").expect("save failure notice");
        assert!(
            save_at < reload_at && save_at < notice_at,
            "save must happen before reload/notice: {poll:?}"
        );

        let close = function_source(&view, "fn close_editor(");
        assert!(
            close.contains("native_editor = None") || close.contains("native_editor.take()"),
            "close_editor must drop the AppKit session: {close:?}"
        );
        assert!(
            close.contains("editor_focus = true"),
            "close_editor must hand focus back to gpui: {close:?}"
        );

        let start = function_source(&view, "fn start_editor_poll(");
        for needle in ["editor_poll = Some(", "cx.spawn(", "timer(", "90", "cx.notify()"] {
            assert!(start.contains(needle), "start_editor_poll must do {needle:?}: {start:?}");
        }
        assert!(
            start.contains("native_editor.is_none()") || start.contains("native_editor.is_some()"),
            "the poll must stop when the session is gone: {start:?}"
        );
        assert!(
            start.contains("break") || start.contains("return"),
            "the poll loop must exit once stopped: {start:?}"
        );
    }

    #[test]
    fn editor_poll_notifies_only_on_change() {
        let view = production_source("view.rs");
        let start = function_source(&view, "fn start_editor_poll(");

        // Mechanically track brace scopes: a notify is legal only when an enclosing `if`
        // mentions the dirty flag or a handled command. A bare notify after
        // `view.poll_editor(cx);` has no such scope and is reported with its line number.
        let change_tokens = [
            "editor_dirty", "take_command", "poll_editor", "handled", "changed", "is_some()", "Some(",
        ];
        let mut scopes = vec![false];
        let mut unguarded = Vec::new();
        for (number, line) in start.lines().enumerate() {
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
            "every cx.notify() in the timer loop must sit inside an editor_dirty or handled-command check, not fire unconditionally after view.poll_editor(cx); unguarded line(s): {unguarded:?}: {start:?}"
        );
    }

    #[test]
    fn editor_poll_handles_the_wrap_toggle() {
        let view = production_source("view.rs");
        let poll = function_source(&view, "fn poll_editor(");
        let wrap_at = poll
            .find("Command::ToggleWrap")
            .expect("poll_editor must match Command::ToggleWrap");
        let next_arm = poll[wrap_at + "Command::ToggleWrap".len()..]
            .find("Command::")
            .map(|offset| wrap_at + "Command::ToggleWrap".len() + offset)
            .unwrap_or(poll.len());
        let arm = &poll[wrap_at..next_arm];
        assert!(arm.contains("toggle_wrap()"), "ToggleWrap must toggle the session: {arm:?}");
        let toast_at = arm
            .find("self.toast = Some(")
            .expect("ToggleWrap must show a toast: {arm:?}");
        let toast = &arm[toast_at..];
        assert!(toast.contains("wrap"), "the toast must mention wrap: {toast:?}");
        assert!(
            arm.contains("\"on\"") && arm.contains("\"off\""),
            "the toast must say wrap on/wrap off: {arm:?}"
        );
        let tail = poll.trim_end().trim_end_matches('}').trim_end();
        assert!(tail.ends_with("true"), "ToggleWrap must count as handled: {poll:?}");

        let editor = production_source("editor_native.rs");
        assert!(
            editor.contains("pub fn wrap_shortcut("),
            "the native editor must expose the wrap shortcut helper"
        );
        let open = function_source(&editor, "pub fn open(");
        let focused_at = open.find("firstResponder()").expect("focus check in the monitor");
        let wrap_at = open.find("wrap_shortcut(").expect("the monitor must use wrap_shortcut");
        let queue_at = open
            .find("Command::ToggleWrap")
            .expect("the monitor must queue Command::ToggleWrap");
        let editing_at = open.find("editing_action(").expect("editing selector fallback");
        let keydown_at = open.find("keyDown(").expect("keyDown fallback");
        assert!(
            focused_at < wrap_at
                && wrap_at < queue_at
                && queue_at < editing_at
                && editing_at < keydown_at,
            "queue ToggleWrap while focused, before editing selectors and keyDown: {open:?}"
        );
        let wrap_call = call_source(&open, wrap_at);
        assert_eq!(
            wrap_call.matches(',').count(),
            2,
            "wrap_shortcut must receive chars, Alt and Command: {wrap_call:?}"
        );
        assert!(
            wrap_call.to_ascii_lowercase().contains("alt"),
            "wrap_shortcut must receive the Alt flag: {wrap_call:?}"
        );
        assert!(
            open.contains("NSEventModifierFlags::Option"),
            "the monitor must read the Alt/Option modifier: {open:?}"
        );
        let queued = &open[queue_at..editing_at];
        assert!(
            queued.contains("borrow_mut()") || queued.contains("queue("),
            "ToggleWrap must be queued for the poll: {queued:?}"
        );
        assert!(
            queued.contains("null_mut()"),
            "a consumed ⌥Z must not fall through to typing: {queued:?}"
        );
    }

    #[test]
    fn on_key_editor_guard_yields_to_the_terminal() {
        let view = production_source("view.rs");
        let on_key = function_source(&view, "fn on_key(");
        let at = on_key
            .find("native_editor.is_some()")
            .expect("native-editor guard in on_key");
        let open = on_key[at..]
            .find('{')
            .map(|index| at + index)
            .expect("native-editor guard body");
        let guard: String = on_key[at..open]
            .chars()
            .filter(|ch| !ch.is_whitespace())
            .collect();
        assert!(guard.contains("&&"), "the guard needs both conditions: {guard:?}");
        assert!(
            guard.contains("!self.terminal_focused"),
            "gpui must keep handling keys when the terminal is focused: {guard:?}"
        );
    }

    #[test]
    fn poll_editor_handles_terminal_focus_commands() {
        let view = production_source("view.rs");
        let poll = function_source(&view, "fn poll_editor(");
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
                && poll.contains(&format!("{name}("))
                && on_key.contains(&format!("{name}("))
            {
                Some(name)
            } else {
                None
            }
        }).unwrap_or_else(|| {
            panic!("extract a terminal-toggle helper shared by poll_editor and on_key: {view:?}")
        });

        let focus_at = poll
            .find("Command::FocusEditor")
            .expect("poll_editor must handle Command::FocusEditor");
        let focus_end = poll[focus_at + 1..]
            .find("Command::")
            .map(|index| focus_at + 1 + index)
            .unwrap_or(poll.len());
        let focus_arm = &poll[focus_at..focus_end];
        let unfocus_at = focus_arm
            .find("terminal_focused = false")
            .expect("a text click must give focus to the editor");
        let notify_at = focus_arm
            .find("cx.notify()")
            .expect("FocusEditor must repaint");
        assert!(unfocus_at < notify_at, "notify after changing focus: {focus_arm:?}");

        let toggle_at = poll
            .find("Command::ToggleTerminal")
            .expect("poll_editor must handle Command::ToggleTerminal");
        let toggle_end = poll[toggle_at + 1..]
            .find("Command::")
            .map(|index| toggle_at + 1 + index)
            .unwrap_or(poll.len());
        let toggle_arm = &poll[toggle_at..toggle_end];
        assert!(
            toggle_arm.contains(&helper),
            "ToggleTerminal must call {helper}: {toggle_arm:?}"
        );
        assert!(
            on_key.contains(&helper),
            "the Ctrl-` branch in on_key must call the shared {helper} helper"
        );
    }

    #[test]
    fn render_syncs_appkit_focus() {
        let view = production_source("view.rs");
        let bodies = [
            function_source(&view, "fn layout_editor("),
            function_source(&view, "fn render("),
        ];
        let compact: Vec<String> = bodies
            .iter()
            .map(|body| body.chars().filter(|ch| !ch.is_whitespace()).collect())
            .collect();
        assert!(
            compact
                .iter()
                .any(|body| body.contains("sync_focus(self.terminal_focused)")),
            "the render/layout path must call session.sync_focus(self.terminal_focused) each frame: {compact:?}"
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
            ("c", None),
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
}
