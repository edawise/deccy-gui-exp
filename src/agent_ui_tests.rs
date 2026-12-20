//! RED tests for Stage C2: the user-facing agent flow.
//!
//! Expected production API (to be implemented by GREEN):
//!
//! Pure module `crate::agent_ui`:
//!   * `AgentNodeRow { id, short, title }` (`Clone + Debug + PartialEq + Eq`)
//!   * `composer_rows(model: &Model, ids: &[String]) -> Vec<AgentNodeRow>`
//!   * `command_preview(command: &[String]) -> String`
//!   * `run_blocker(selected: usize, note: &str, agent: Option<&AgentConfig>,
//!                  agent_error: Option<&str>, agent_running: bool,
//!                  action_running: bool) -> Option<String>`
//!   * `AgentStatus { Running, Exited { code: Option<i32>, cancelled: bool } }`
//!     with `label(&self) -> String` and `is_running(&self) -> bool`
//!   * `QuitDecision { Warn, Quit, KillAndQuit }`
//!   * `quit_decision(editor_dirty: bool, editor_warned: bool,
//!                    agent_running: bool, agent_quit_armed: bool) -> QuitDecision`
//!
//! `AppView`:
//!   * `pub(crate) agent_composer: Option<AgentComposer>` (single source of truth)
//!   * `pub(crate) agent_quit_armed: bool`
//!   * `open_agent_composer(&mut self, window: &mut Window, cx: &mut Context<Self>)`
//!   * `close_agent_composer(&mut self, window: &mut Window, cx: &mut Context<Self>)`
//!   * `agent_composer_note(&self) -> Option<Entity<TextareaState>>`
//!   * `agent_composer_error(&self) -> Option<String>`
//!   * `agent_composer_rows(&self) -> Vec<crate::agent_ui::AgentNodeRow>`
//!   * `submit_agent(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Result<(), String>`
//!   * `agent_is_running(&self) -> bool`
//!   * `agent_status(&self) -> Option<crate::agent_ui::AgentStatus>`
//!   * `agent_log_text(&self) -> String`
//!   * `agent_log_truncated(&self) -> bool`
//!   * `agent_command_template(&self) -> Option<String>`
//!   * `pump_agent(&mut self, cx: &mut Context<Self>)`
//!   * `cancel_agent(&mut self, cx: &mut Context<Self>)`
//!
//! `panels.rs`:
//!   * `DrawerTab::Agent`, `DRAWER_TABS = [Terminal, Outputs, Agent]`
//!   * `render_agent_composer(view: Entity<AppView>, cx: &mut App) -> Dialog`
//!   * Agent tab body in `render_drawer`.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use gpui::component::input::TextareaState;
use gpui::Entity;

use crate::agent::AgentConfig;
use crate::agent_ui::{
    command_preview, composer_rows, quit_decision, run_blocker, AgentStatus, QuitDecision,
};
use crate::model::Model;
use crate::panels::DrawerTab;
use crate::view::AppView;

static NEXT_STORE: AtomicUsize = AtomicUsize::new(0);

struct AgentStore {
    root: PathBuf,
    capture: PathBuf,
}

impl AgentStore {
    fn new(name: &str) -> AgentStore {
        let root = std::env::temp_dir().join(format!(
            "deccy-gui-agent-c2-{name}-{}-{}",
            std::process::id(),
            NEXT_STORE.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join(".deccy/nodes")).expect("create nodes dir");
        let capture = root.join(".agent-capture");
        fs::create_dir_all(&capture).expect("create capture dir");
        AgentStore { root, capture }
    }

    fn write_node(&self, id: &str, title: &str, claim: Option<(&str, &str)>) {
        let mut claims = serde_json::Map::new();
        if let Some((path, content)) = claim {
            fs::write(self.root.join(path), content).expect("write claimed file");
            let digest = deccy::canonical::blob_digest(content.as_bytes());
            claims.insert(path.to_string(), serde_json::Value::String(digest));
        }
        let document = serde_json::json!({
            "claims": claims,
            "id": id,
            "kind": "decision",
            "rationale": null,
            "title": title,
            "type": "text",
        });
        fs::write(
            self.root.join(".deccy/nodes").join(format!("{id}.json")),
            format!("{document}\n"),
        )
        .expect("write node");
    }

    fn write_settings_command(&self, command: Vec<String>) {
        let document = serde_json::json!({ "agent": { "command": command } });
        fs::write(
            self.root.join(".deccy/settings.json"),
            document.to_string(),
        )
        .expect("write settings");
    }

    fn write_script(&self, name: &str, body: &str) -> PathBuf {
        fs::create_dir_all(&self.capture).expect("capture dir");
        let path = self.capture.join(name);
        fs::write(&path, format!("#!/bin/sh\n{body}\n")).expect("write script");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).expect("chmod script");
        path
    }

    fn load_model(&self) -> Model {
        Model::load(&self.root).expect("load fixture model")
    }
}

impl Drop for AgentStore {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn init(cx: &mut gpui::TestAppContext) {
    cx.update(|cx| {
        gpui::init(cx);
        crate::theme::install(cx);
    });
}

macro_rules! mount_agent_view {
    ($cx:expr, $root:expr) => {{
        use gpui::AppContext as _;
        use std::cell::RefCell;
        use std::rc::Rc;
        let root = $root;
        let captured = Rc::new(RefCell::new(None));
        let capture = captured.clone();
        let (_, cx) = $cx.add_window_view(move |window, cx| {
            let app: &mut gpui::App = cx;
            let view = app.new(|cx| AppView::new(root.clone(), None, window, cx));
            *capture.borrow_mut() = Some(view.clone());
            gpui::component::Root::new(view, window, cx)
        });
        let view = captured.borrow().clone().expect("capture AppView");
        (view, cx)
    }};
}

fn open_composer(view: &Entity<AppView>, cx: &mut gpui::VisualTestContext) {
    cx.update(|window, cx| {
        view.update(cx, |view, cx| view.open_agent_composer(window, cx));
    });
}

fn close_composer(view: &Entity<AppView>, cx: &mut gpui::VisualTestContext) {
    cx.update(|window, cx| {
        view.update(cx, |view, cx| view.close_agent_composer(window, cx));
    });
}

fn set_composer_note(view: &Entity<AppView>, cx: &mut gpui::VisualTestContext, text: &str) {
    let note: Entity<TextareaState> = view
        .read_with(cx, |view: &AppView, _| view.agent_composer_note())
        .expect("open composer must expose its multiline note state");
    cx.update(|window, cx| {
        note.update(cx, |state, cx| state.set_value(text, window, cx));
    });
}

fn composer_note_text(view: &Entity<AppView>, cx: &mut gpui::VisualTestContext) -> String {
    view.read_with(cx, |view: &AppView, app| {
        view.agent_composer_note()
            .map(|note| note.read(app).value().to_string())
            .unwrap_or_default()
    })
}

fn submit_agent(
    view: &Entity<AppView>,
    cx: &mut gpui::VisualTestContext,
) -> Result<(), String> {
    cx.update(|window, cx| view.update(cx, |view, cx| view.submit_agent(window, cx)))
}

fn pump_agent(view: &Entity<AppView>, cx: &mut gpui::VisualTestContext) {
    view.update(cx, |view, cx| view.pump_agent(cx));
}

fn wait_until(
    view: &Entity<AppView>,
    cx: &mut gpui::VisualTestContext,
    label: &str,
    mut done: impl FnMut(&AppView) -> bool,
) {
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        pump_agent(view, cx);
        if view.read_with(cx, |view: &AppView, _| done(view)) {
            return;
        }
        if Instant::now() >= deadline {
            let agent_log = view.read_with(cx, |view: &AppView, _| view.agent_log_text());
            panic!("timed out waiting for {label}; agent log so far: {agent_log:?}");
        }
        cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn agent_status(view: &Entity<AppView>, cx: &mut gpui::VisualTestContext) -> Option<AgentStatus> {
    view.read_with(cx, |view: &AppView, _| view.agent_status())
}

// ---------------------------------------------------------------------------------------------
// Pure helper gates.

#[test]
fn stage_c2_composer_rows_follow_store_order_and_skip_non_nodes() {
    let store = AgentStore::new("rows");
    let a = "z".repeat(32);
    let b = "y".repeat(32);
    store.write_node(&a, "Alpha title", None);
    store.write_node(&b, "Beta title", None);
    let model = store.load_model();
    let missing = "x".repeat(32);
    let ghost = "w".repeat(32);

    let rows = composer_rows(&model, &[a.clone(), missing, b.clone(), ghost]);
    assert_eq!(
        rows.len(),
        2,
        "composer rows must contain only real loaded nodes, not unknown or ghost ids: {rows:?}"
    );
    let expected_order: Vec<String> = model
        .order
        .iter()
        .filter(|id| **id == a || **id == b)
        .cloned()
        .collect();
    assert_eq!(
        rows.iter().map(|row| row.id.clone()).collect::<Vec<_>>(),
        expected_order,
        "composer rows must use stable store order, not selection order"
    );
    for row in &rows {
        let node = model.nodes.get(&row.id).expect("row must name a real node");
        assert_eq!(row.short, node.short, "composer row must show the node's short id");
        assert_eq!(row.title, node.title, "composer row must show the node's title");
    }
    assert_eq!(
        rows.iter().map(|row| row.title.as_str()).collect::<Vec<_>>(),
        if expected_order[0] == a {
            vec!["Alpha title", "Beta title"]
        } else {
            vec!["Beta title", "Alpha title"]
        }
    );
}

#[test]
fn stage_c2_command_preview_joins_argv_and_keeps_placeholder_literal() {
    let command = vec![
        "agent".to_string(),
        "--flag".to_string(),
        "value with spaces".to_string(),
        "{prompt}".to_string(),
    ];
    assert_eq!(
        command_preview(&command),
        "agent --flag value with spaces {prompt}",
        "preview must join argv for display and show the placeholder literally"
    );
    assert_eq!(command_preview(&[]), "", "empty command has an empty preview");
}

#[test]
fn stage_c2_run_blocker_validates_every_gate() {
    let config = AgentConfig {
        command: vec!["agent".to_string()],
    };
    assert_eq!(
        run_blocker(1, "do the work", Some(&config), None, false, false),
        None,
        "a selected node, non-blank note, valid config and idle slots may run"
    );

    let no_selection = run_blocker(0, "do it", Some(&config), None, false, false)
        .expect("zero selected nodes must block");
    assert!(
        no_selection.to_lowercase().contains("select")
            || no_selection.to_lowercase().contains("node"),
        "no-selection blocker must explain the selection requirement: {no_selection:?}"
    );

    assert!(
        run_blocker(1, " \n\t ", Some(&config), None, false, false).is_some(),
        "a whitespace-only note must block"
    );

    let error = run_blocker(1, "go", None, Some("agent.command must be an array"), false, false)
        .expect("a configured agent_error must block");
    assert!(
        error.contains("agent.command must be an array"),
        "a malformed agent config must show its own error: {error:?}"
    );

    let missing = run_blocker(1, "go", None, None, false, false)
        .expect("no configured agent must block");
    assert!(
        missing.contains(".deccy/settings.json"),
        "a missing agent config must point at .deccy/settings.json: {missing:?}"
    );

    assert!(
        run_blocker(1, "go", Some(&config), None, true, false).is_some(),
        "an already running agent must block a second run"
    );
    assert!(
        run_blocker(1, "go", Some(&config), None, false, true).is_some(),
        "a running deccy action task must block starting an agent"
    );
}

#[test]
fn stage_c2_agent_status_labels_cover_running_exit_failure_signal_and_cancel() {
    let running = AgentStatus::Running;
    assert!(running.is_running());
    assert!(running.label().to_lowercase().contains("running"));

    let exited = AgentStatus::Exited {
        code: Some(0),
        cancelled: false,
    };
    assert!(!exited.is_running());
    assert!(
        exited.label().to_lowercase().contains("exit")
            && exited.label().contains('0'),
        "exit 0 status must show the code: {:?}",
        exited.label()
    );

    let failed = AgentStatus::Exited {
        code: Some(7),
        cancelled: false,
    };
    let failed_label = failed.label().to_lowercase();
    assert!(
        failed_label.contains('7')
            && (failed_label.contains("exit") || failed_label.contains("fail")),
        "a nonzero exit must show the exit code / failure: {:?}",
        failed.label()
    );

    let signalled = AgentStatus::Exited {
        code: None,
        cancelled: false,
    };
    assert!(
        signalled.label().to_lowercase().contains("signal"),
        "a missing exit code without cancellation must read as a signal: {:?}",
        signalled.label()
    );

    let cancelled = AgentStatus::Exited {
        code: None,
        cancelled: true,
    };
    assert!(
        cancelled.label().to_lowercase().contains("cancel"),
        "a cancelled exit must show cancelled: {:?}",
        cancelled.label()
    );
    let cancelled_with_code = AgentStatus::Exited {
        code: Some(-9),
        cancelled: true,
    };
    assert!(
        cancelled_with_code.label().to_lowercase().contains("cancel"),
        "cancellation must take precedence over the kill code: {:?}",
        cancelled_with_code.label()
    );
}

#[test]
fn stage_c2_quit_decision_warns_once_then_kills_and_preserves_editor_guard() {
    assert_eq!(quit_decision(false, false, false, false), QuitDecision::Quit);
    assert_eq!(
        quit_decision(true, false, false, false),
        QuitDecision::Warn,
        "a dirty editor must still warn first"
    );
    assert_eq!(
        quit_decision(true, true, false, false),
        QuitDecision::Quit,
        "an already-warned dirty editor may quit"
    );
    assert_eq!(
        quit_decision(false, false, true, false),
        QuitDecision::Warn,
        "a running agent must warn on the first quit"
    );
    assert_eq!(
        quit_decision(false, false, true, true),
        QuitDecision::KillAndQuit,
        "the second quit must terminate the running agent and quit"
    );
    assert_eq!(
        quit_decision(true, false, true, false),
        QuitDecision::Warn,
        "a dirty editor plus running agent warns first instead of quitting"
    );
    assert_eq!(
        quit_decision(true, false, true, true),
        QuitDecision::Warn,
        "an already-armed agent quit must still warn for an unwarned dirty editor first"
    );
    assert_eq!(
        quit_decision(true, true, true, false),
        QuitDecision::Warn,
        "an armed agent warning still blocks until its own confirmation"
    );
    assert_eq!(
        quit_decision(true, true, true, true),
        QuitDecision::KillAndQuit,
        "once both editor and agent confirmations are resolved, terminate the agent and quit"
    );
}

// ---------------------------------------------------------------------------------------------
// Source / rendering invariants.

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
    .filter_map(|marker| rest[1..].find(marker).map(|offset| offset + 1))
    .min()
    .unwrap_or(rest.len());
    &rest[..end]
}

#[test]
fn stage_c2_actions_menu_has_no_ask_agent_row() {
    let panels = production_source("panels.rs");
    let menu = function_source(&panels, "fn render_actions_menu(");
    let content_at = menu.find(".content(").expect("actions popover content");
    let content = &menu[content_at..];

    for forbidden in ["ask agent", "ask-agent", "open_agent_composer("] {
        assert!(
            !menu.contains(forbidden),
            "the actions dropdown must no longer offer ask agent ({forbidden:?}) now that it lives on the card context menu: {menu:?}"
        );
    }
    assert!(
        content.contains("available_actions(model,"),
        "the actions dropdown must keep its deccy CLI action rows: {content:?}"
    );

    let view = production_source("view.rs");
    let open = function_source(&view, "fn open_agent_composer(");
    for needle in [
        "agent_composer = Some(",
        "actions_open = false",
        "filters_open = false",
        "search.active = false",
        "window.open_dialog(cx,",
    ] {
        assert!(
            open.contains(needle),
            "open_agent_composer must contain {needle:?}: {open:?}"
        );
    }
}

#[test]
fn stage_c2_card_context_menu_offers_ask_agent_first() {
    let graph = production_source("graph_pane.rs");
    let menu_at = graph
        .find(".context_menu(")
        .expect("real cards must attach the context menu");
    let menu = &graph[menu_at..];
    let ask_at = menu
        .find("ask agent")
        .unwrap_or_else(|| panic!("the card context menu must offer `ask agent`: {menu:?}"));
    let copy_at = menu
        .find("copy id")
        .unwrap_or_else(|| panic!("the card context menu must keep `copy id`: {menu:?}"));
    assert!(
        ask_at < copy_at,
        "ask agent must be the first item in the card context menu (ask@{ask_at}, copy@{copy_at}): {menu:?}"
    );
    assert!(
        menu.contains("open_agent_composer("),
        "activating ask agent must open the composer: {menu:?}"
    );
    assert!(
        menu.contains("selected_ids(")
            || menu.contains(".selection")
            || menu.contains("selection.")
            || menu.contains("is_selected("),
        "the card menu's ask-agent label must count the selection / test the clicked card: {menu:?}"
    );
    assert!(
        menu.contains("shows_working_tree(") && menu.contains("diff"),
        "the card menu must gate ask agent to the plain working tree (absent in diff mode incl. working-tree comparisons, and on revision bases): {menu:?}"
    );
}

#[test]
fn stage_c2_composer_is_a_dialog_with_textarea_and_every_close_path_clears_state() {
    let panels = production_source("panels.rs");
    assert!(
        panels.contains("fn render_agent_composer("),
        "panels.rs must render the agent composer dialog"
    );
    let composer = function_source(&panels, "fn render_agent_composer(");
    for needle in [
        "Dialog::new(cx)",
        "Textarea::new(",
        "agent_composer",
    ] {
        assert!(
            composer.contains(needle),
            "render_agent_composer must contain {needle:?}: {composer:?}"
        );
    }
    assert!(
        !composer.contains("InputState::new("),
        "the composer note must be a multiline TextareaState, not a single-line InputState: {composer:?}"
    );
    for needle in [
        "agent_composer_note(",
        "agent_composer_rows(",
        "select_toggle(",
        "agent_command_template(",
        "run_blocker(",
        "submit_agent(",
        "close_agent_composer(",
        "error",
    ] {
        assert!(
            composer.contains(needle) || panels.contains(needle),
            "composer rendering/wiring must contain {needle:?}: {composer:?}"
        );
    }
    // The dialog's own close path must clear the single-source-of-truth state.
    let close_at = composer.find(".on_close(").expect("composer dialog on_close");
    let on_close = &composer[close_at..(close_at + 600).min(composer.len())];
    assert!(
        on_close.contains("agent_composer = None") || on_close.contains("close_agent_composer("),
        "Dialog on_close must clear agent_composer: {on_close:?}"
    );

    let view = production_source("view.rs");
    let app_view = function_source(&view, "pub struct AppView {");
    for field in ["agent_composer: Option<", "agent_quit_armed: bool"] {
        assert!(
            app_view.contains(field),
            "AppView must own {field:?}: {app_view:?}"
        );
    }
    let new = function_source(&view, "pub fn new(");
    for needle in ["agent_composer: None", "agent_quit_armed: false"] {
        assert!(new.contains(needle), "AppView::new must initialise {needle:?}: {new:?}");
    }
    let close = function_source(&view, "fn close_agent_composer(");
    for needle in ["agent_composer = None", "window.close_dialog(", "cx.notify()"] {
        assert!(
            close.contains(needle),
            "close_agent_composer must contain {needle:?}: {close:?}"
        );
    }
    let on_key = function_source(&view, "fn on_key(");
    let escape = on_key.find("Intent::Escape =>").expect("Escape arm in on_key");
    let arm = &on_key[escape..];
    let composer_at = arm
        .find("agent_composer")
        .expect("Escape arm must close the agent composer");
    let settings_at = arm.find("settings_open").expect("Escape still closes settings");
    let filters_at = arm.find("filters_open").expect("Escape still closes filters");
    let selected_at = arm
        .find("self.selected = None")
        .or_else(|| arm.find("clear_selection("))
        .expect("Escape still clears selection");
    assert!(
        composer_at < settings_at && settings_at < filters_at && filters_at < selected_at,
        "Escape must close agent_composer before settings, filters and selection: composer={composer_at} settings={settings_at} filters={filters_at} selected={selected_at}: {arm:?}"
    );
}

#[test]
fn stage_c2_agent_drawer_tab_shows_empty_state_header_cancel_log_and_truncation() {
    let panels = production_source("panels.rs");
    assert!(
        panels.contains("Agent,"),
        "DrawerTab must gain an Agent variant: {panels:?}"
    );
    let tabs = {
        let rest = panels
            .split("const DRAWER_TABS")
            .nth(1)
            .expect("DRAWER_TABS declaration");
        let end = rest
            .find("];")
            .map(|at| at + 2)
            .or_else(|| rest.find(';').map(|at| at + 1))
            .expect("DRAWER_TABS end");
        &rest[..end]
    };
    for needle in ["DrawerTab::Terminal", "DrawerTab::Outputs", "DrawerTab::Agent", "3"] {
        assert!(
            tabs.contains(needle),
            "DRAWER_TABS must include Terminal, Outputs and Agent (array length 3): {tabs:?}"
        );
    }
    let drawer = function_source(&panels, "fn render_drawer(");
    for needle in [
        "TabBar::new(\"drawer-tabs\")",
        "\"drawer-tab-terminal\"",
        "\"drawer-tab-outputs\"",
        "\"drawer-tab-agent\"",
        ".label(\"Agent\")",
        "DrawerTab::Agent =>",
    ] {
        assert!(
            drawer.contains(needle),
            "render_drawer must render the Agent tab: missing {needle:?}: {drawer:?}"
        );
    }
    let terminal_at = drawer.find("DrawerTab::Terminal").expect("terminal arm");
    let outputs_at = drawer.find("DrawerTab::Outputs").expect("outputs arm");
    let agent_at = drawer.find("DrawerTab::Agent =>").expect("agent arm");
    assert!(
        terminal_at < outputs_at && outputs_at < agent_at,
        "drawer tab arms must be Terminal, Outputs, Agent in order: {terminal_at}/{outputs_at}/{agent_at}"
    );
    let agent_arm = &drawer[agent_at..];

    for needle in [
        "no agent run yet",
        "agent_command_template(",
        "agent_status(",
        ".label()",
        "cancel_agent(",
        "agent_is_running(",
        "agent_log_text(",
        "agent_log_truncated(",
        "truncated",
        "font_family(\"Menlo\")",
        "overflow_y_scroll",
    ] {
        assert!(
            agent_arm.contains(needle),
            "the Agent tab body must contain {needle:?}: {agent_arm:?}"
        );
    }
    // Cancel is only available while running.
    let cancel_at = agent_arm
        .find("Cancel")
        .or_else(|| agent_arm.find("\"cancel\""))
        .or_else(|| agent_arm.find("label(\"cancel\")"))
        .expect("Agent tab must have a visible Cancel control");
    let cancel_window = &agent_arm[cancel_at.saturating_sub(1200)..(cancel_at + 800).min(agent_arm.len())];
    assert!(
        cancel_window.contains("agent_is_running("),
        "Cancel must be gated on the agent still running: {cancel_window:?}"
    );
}

#[test]
fn stage_c2_running_agent_status_bar_and_action_refusal_are_wired() {
    let view = production_source("view.rs");
    let render = function_source(&view, "fn render(");
    let feedback_at = render
        .find("let (feedback, feedback_color)")
        .expect("feedback selection in render");
    let feedback = &render[feedback_at..(feedback_at + 900).min(render.len())];
    assert!(
        feedback.contains("\"running agent\""),
        "the status bar must show `running agent` while an agent is active: {feedback:?}"
    );
    assert!(
        feedback.contains("agent_is_running(") || feedback.contains("agent_status("),
        "the agent feedback branch must read the agent running state: {feedback:?}"
    );
    let actions = production_source("actions.rs");
    let start = function_source(&actions, "fn start_actions(");
    assert!(
        start.contains("agent_is_running("),
        "UI-triggered deccy actions must be refused while an agent is running: {start:?}"
    );

    let view = production_source("view.rs");
    let pump = function_source(&view, "fn pump_agent(");
    for needle in [
        "try_recv(",
        "AgentEvent::Output",
        "AgentEvent::Exited",
        "AgentLog",
        ".push(",
        ".finish(",
        "cancelled",
        "reload(cx)",
        "agent_quit_armed = false",
    ] {
        assert!(
            pump.contains(needle) || view.contains(needle),
            "pump_agent must drain/finish the log, track cancellation and reload on exit ({needle:?}): {pump:?}"
        );
    }
    assert!(
        pump.contains("reload(cx)"),
        "process exit (including nonzero/cancelled) must always trigger a store reload: {pump:?}"
    );
    let cancel = function_source(&view, "fn cancel_agent(");
    for needle in ["cancel()", "agent"] {
        assert!(
            cancel.contains(needle),
            "cancel_agent must cancel the AgentSession: {cancel:?}"
        );
    }
    let submit = function_source(&view, "fn submit_agent(");
    for needle in [
        "build_prompt(",
        "invocation(",
        "AgentSession::spawn(",
        "drawer_open = true",
        "drawer_tab = DrawerTab::Agent",
        "cx.spawn(",
        "pump_agent(",
        "agent_quit_armed = false",
    ] {
        assert!(
            submit.contains(needle) || view.contains(needle),
            "submit_agent must build/validate/spawn via AgentSession, open the Agent tab and poll via pump_agent ({needle:?}): {submit:?}"
        );
    }
    assert!(
        submit.contains("AgentSession::spawn("),
        "submit_agent must spawn the configured CLI directly via AgentSession: {submit:?}"
    );
    let _ = &render;
}

#[test]
fn stage_c2_quit_guard_warns_then_terminates_the_running_agent() {
    let view = production_source("view.rs");
    let quit = function_source(&view, "fn request_quit(");
    for needle in [
        "quit_action(",
        "UNSAVED_QUIT_NOTICE",
        "Esc::Warn",
        "arm_warning()",
        "Esc::Close",
        "cx.quit()",
        "None",
        "agent_quit_armed",
        "agent_is_running(",
        "quit_decision(",
        "cx.notify()",
    ] {
        assert!(
            quit.contains(needle),
            "request_quit must preserve editor warning behaviour and add the agent quit guard ({needle:?}): {quit:?}"
        );
    }
    let warn_at = quit.find("Esc::Warn").expect("warn branch");
    let kill_at = quit
        .find("cancel_agent(")
        .or_else(|| quit.find("KillAndQuit"))
        .expect("agent termination on confirmed quit");
    let quit_at = quit.find("cx.quit()").expect("cx.quit");
    assert!(
        warn_at < kill_at && quit_at > warn_at,
        "the first quit warns without quitting; confirmed quit cancels the agent and quits: {quit:?}"
    );
    let warn_region = &quit[warn_at..kill_at.min(quit_at).max(warn_at + 1)];
    assert!(
        warn_region.contains("cx.notify()"),
        "arming the agent quit warning must repaint the visible notice: {warn_region:?}"
    );
    let submit = function_source(&view, "fn submit_agent(");
    assert!(
        submit.contains("agent_quit_armed = false"),
        "starting an agent must reset quit-warning arming: {submit:?}"
    );
    let pump = function_source(&view, "fn pump_agent(");
    assert!(
        pump.contains("agent_quit_armed = false"),
        "ending an agent must reset quit-warning arming: {pump:?}"
    );
}

#[test]
fn stage_c2_no_command_in_view_or_panels_and_no_extra_actions() {
    let view = production_source("view.rs");
    let panels = production_source("panels.rs");
    assert!(
        !view.contains("Command::") && !panels.contains("Command::"),
        "agent spawning must use agent_run::AgentSession, never std::process::Command in view/panels"
    );
    assert!(
        view.contains("AgentSession::spawn("),
        "view must spawn through AgentSession::spawn"
    );
    let render = function_source(&view, "fn render(");
    assert_eq!(
        render.matches(".on_action(").count(),
        4,
        "Stage C2 adds no GPUI global action/keybinding: render keeps exactly four .on_action handlers"
    );
    let new = function_source(&view, "pub fn new(");
    for forbidden in ["KeyBinding::new(\"cmd-a\"", "KeyBinding::new(\"cmd-k\""] {
        assert!(!new.contains(forbidden), "no new agent shortcut binding may be added");
    }
}

// ---------------------------------------------------------------------------------------------
// Headless GPUI behaviour.

#[gpui::test]
fn stage_c2_open_composer_clears_modals_and_escape_closes_before_selection(
    cx: &mut gpui::TestAppContext,
) {
    use gpui::test::TestWindowExt as _;
    init(cx);
    let store = AgentStore::new("escape");
    let a = "z".repeat(32);
    let b = "y".repeat(32);
    store.write_node(&a, "Alpha", None);
    store.write_node(&b, "Beta", None);
    let (view, mut cx) = mount_agent_view!(cx, store.root.clone());
    view.update(cx, |view, cx| {
        view.select(a.clone(), cx);
        view.select_toggle(b.clone(), cx);
        view.actions_open = true;
        view.filters_open = true;
        view.search.active = true;
        cx.notify();
    });
    open_composer(&view, &mut cx);
    view.read_with(cx, |view: &AppView, _| {
        assert!(view.agent_composer.is_some(), "open_agent_composer must create the composer state");
        assert!(!view.actions_open, "opening the composer must close the actions menu");
        assert!(!view.filters_open, "opening the composer must close the filters menu");
        assert!(!view.search.active, "opening the composer must leave search mode");
    });
    let selected_before = view.read_with(cx, |view: &AppView, _| view.selected_ids());
    cx.update(|window, cx| {
        window.render_frame(cx);
    });
    cx.update(|window, cx| {
        window.press("escape", cx);
    });
    cx.run_until_parked();
    view.read_with(cx, |view: &AppView, _| {
        assert!(view.agent_composer.is_none(), "Escape must close the composer");
        assert_eq!(
            view.selected_ids(),
            selected_before,
            "Escape closing the composer must not clear the node selection"
        );
    });
    // Explicit close also clears state and can be called with no dialog mounted.
    open_composer(&view, &mut cx);
    close_composer(&view, &mut cx);
    view.read_with(cx, |view: &AppView, _| {
        assert!(view.agent_composer.is_none(), "close_agent_composer must clear composer state");
    });
}

#[gpui::test]
fn stage_c2_composer_rows_update_on_removal_and_reload(cx: &mut gpui::TestAppContext) {
    init(cx);
    let store = AgentStore::new("removal");
    let a = "z".repeat(32);
    let b = "y".repeat(32);
    store.write_node(&a, "Alpha", None);
    store.write_node(&b, "Beta", None);
    store.write_settings_command(vec!["/bin/true".into()]);
    let (view, mut cx) = mount_agent_view!(cx, store.root.clone());
    view.update(cx, |view, cx| {
        view.select(a.clone(), cx);
        view.select_toggle(b.clone(), cx);
    });
    open_composer(&view, &mut cx);
    set_composer_note(&view, &mut cx, "please inspect");
    let rows = view.read_with(cx, |view: &AppView, _| view.agent_composer_rows());
    assert_eq!(rows.len(), 2, "composer must list both selected real nodes");
    for row in &rows {
        assert!(
            !row.short.is_empty() && !row.title.is_empty(),
            "each composer row must expose short id and title: {row:?}"
        );
    }

    // The per-row remove control removes the node from the selection; the composer
    // stays open and its list shrinks.
    view.update(cx, |view, cx| view.select_toggle(a.clone(), cx));
    view.read_with(cx, |view: &AppView, _| {
        assert_eq!(view.selected_ids(), vec![b.clone()]);
        assert!(
            view.agent_composer.is_some(),
            "removing one node from the composer list must not close the composer"
        );
        let rows = view.agent_composer_rows();
        assert_eq!(rows.len(), 1, "removal must update the composer list: {rows:?}");
        assert_eq!(rows[0].id, b);
    });

    // Deleting the last selected node and reloading leaves no rows; Run is unavailable.
    fs::remove_file(store.root.join(".deccy/nodes").join(format!("{b}.json")))
        .expect("remove b node");
    view.update(cx, |view, cx| view.reload(cx));
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        cx.run_until_parked();
        if view.read_with(cx, |view: &AppView, _| view.agent_composer_rows().is_empty()) {
            break;
        }
        assert!(Instant::now() < deadline, "reload did not clear the composer rows");
        std::thread::sleep(Duration::from_millis(5));
    }
    view.read_with(cx, |view: &AppView, _| {
        assert!(view.selected_ids().is_empty());
        assert!(view.agent_composer_rows().is_empty());
    });
    let result = submit_agent(&view, &mut cx);
    assert!(
        result.is_err(),
        "Run must be unavailable when no real selected nodes remain"
    );
    view.read_with(cx, |view: &AppView, _| {
        assert!(view.agent_composer.is_some(), "failed submission keeps composer open");
        assert!(!view.agent_is_running(), "no agent may start without selected nodes");
        assert!(view.agent_status().is_none(), "no run state is created");
    });
}

#[gpui::test]
fn stage_c2_missing_or_invalid_agent_config_blocks_with_clear_error(
    cx: &mut gpui::TestAppContext,
) {
    init(cx);
    let store = AgentStore::new("config");
    let node = "z".repeat(32);
    store.write_node(&node, "Alpha", None);
    let (view, mut cx) = mount_agent_view!(cx, store.root.clone());
    view.update(cx, |view, cx| view.select(node.clone(), cx));
    open_composer(&view, &mut cx);
    set_composer_note(&view, &mut cx, "do work");

    let missing = submit_agent(&view, &mut cx).expect_err("missing agent config must block Run");
    assert!(
        missing.contains(".deccy/settings.json"),
        "missing-config message must point at .deccy/settings.json: {missing:?}"
    );
    view.read_with(cx, |view: &AppView, _| {
        assert!(view.agent_composer.is_some(), "failed validation keeps composer open");
        assert!(!view.agent_is_running());
        assert!(view.agent_status().is_none());
        let inline = view
            .agent_composer_error()
            .expect("the composer must expose an inline blocker error");
        assert!(
            inline.contains(".deccy/settings.json")
                || missing.contains(inline.as_str())
                || inline.contains(missing.as_str()),
            "the inline blocker must show the missing-config error: inline={inline:?} result={missing:?}"
        );
    });
    assert_eq!(
        composer_note_text(&view, &mut cx),
        "do work",
        "a blocked submit must keep the draft note"
    );

    // Simulate a reload that found malformed agent settings; agent_error must be shown.
    let parse_error = "agent.command must be an array of strings";
    view.update(cx, |view, _| {
        view.settings.agent = None;
        view.settings.agent_error = Some(parse_error.to_string());
    });
    let invalid = submit_agent(&view, &mut cx).expect_err("invalid agent config must block Run");
    assert!(
        invalid.contains(parse_error),
        "the composer must surface settings.agent_error verbatim: {invalid:?}"
    );
    view.read_with(cx, |view: &AppView, _| {
        let inline = view
            .agent_composer_error()
            .expect("agent_error must be shown inline in the composer");
        assert!(
            inline.contains(parse_error)
                || invalid.contains(inline.as_str())
                || inline.contains(invalid.as_str()),
            "the inline composer error must surface settings.agent_error: inline={inline:?} result={invalid:?}"
        );
        assert!(view.agent_composer.is_some());
        assert!(!view.agent_is_running());
    });
}

#[gpui::test]
fn stage_c2_whitespace_note_and_running_action_task_block_run(
    cx: &mut gpui::TestAppContext,
) {
    init(cx);
    let store = AgentStore::new("blockers");
    let node = "z".repeat(32);
    store.write_node(&node, "Alpha", None);
    store.write_settings_command(vec!["/bin/true".into()]);
    let (view, mut cx) = mount_agent_view!(cx, store.root.clone());
    view.update(cx, |view, cx| view.select(node.clone(), cx));
    open_composer(&view, &mut cx);
    set_composer_note(&view, &mut cx, "  \n\t ");
    assert!(
        submit_agent(&view, &mut cx).is_err(),
        "a whitespace-only note must block Run"
    );
    view.read_with(cx, |view: &AppView, _| {
        assert!(view.agent_composer.is_some());
        assert!(!view.agent_is_running());
        assert!(view.agent_status().is_none());
    });

    set_composer_note(&view, &mut cx, "now run");
    view.update(cx, |view, cx| {
        view.action_task = Some(cx.spawn(async move |_this, cx| {
            cx.background_executor()
                .timer(Duration::from_secs(60))
                .await;
        }));
    });
    let blocked = submit_agent(&view, &mut cx)
        .expect_err("a running deccy action task must block starting an agent");
    assert!(!blocked.is_empty(), "action-task blocker must explain the refusal");
    view.read_with(cx, |view: &AppView, _| {
        assert!(view.agent_composer.is_some());
        assert!(!view.agent_is_running());
        assert!(view.agent_status().is_none());
    });
    view.update(cx, |view, _| view.action_task = None);
    close_composer(&view, &mut cx);
}

#[gpui::test]
fn stage_c2_spawn_failure_keeps_composer_draft_and_creates_no_run_state(
    cx: &mut gpui::TestAppContext,
) {
    init(cx);
    let store = AgentStore::new("spawn-failure");
    let node = "z".repeat(32);
    store.write_node(&node, "Alpha", None);
    store.write_settings_command(vec!["/definitely/missing/deccy-agent-binary".into()]);
    let (view, mut cx) = mount_agent_view!(cx, store.root.clone());
    view.update(cx, |view, cx| view.select(node.clone(), cx));
    open_composer(&view, &mut cx);
    set_composer_note(&view, &mut cx, "keep this draft");
    let draft = "keep this draft";
    let result = submit_agent(&view, &mut cx);
    assert!(result.is_err(), "spawn failure must be reported to the caller");
    let error = result.expect_err("spawn failure message");
    assert!(!error.is_empty(), "spawn failure must carry the OS error text");
    view.read_with(cx, |view: &AppView, _| {
        assert!(view.agent_composer.is_some(), "spawn failure keeps composer open");
        let inline = view
            .agent_composer_error()
            .expect("spawn failure must be shown inline in the composer");
        assert!(
            inline == error
                || inline.contains(error.as_str())
                || error.contains(inline.as_str()),
            "the inline composer error must surface the spawn failure: inline={inline:?} result={error:?}"
        );
        assert!(!view.agent_is_running(), "no running flag on spawn failure");
        assert!(view.agent_status().is_none(), "no run state on spawn failure");
        assert!(!view.drawer_open, "spawn failure must not open the drawer");
        assert_eq!(view.drawer_tab, DrawerTab::Terminal, "drawer tab stays default");
        assert!(view.runs.is_empty(), "spawn failure must not log an action run");
    });
    assert_eq!(
        composer_note_text(&view, &mut cx),
        draft,
        "spawn failure must preserve the draft note"
    );
}

#[gpui::test]
fn stage_c2_stdin_agent_run_end_to_end_and_reload_on_exit(cx: &mut gpui::TestAppContext) {
    init(cx);
    let store = AgentStore::new("stdin-run");
    let a = "z".repeat(32);
    let b = "y".repeat(32);
    store.write_node(&a, "Alpha", None);
    store.write_node(&b, "Beta", Some(("claim.md", "clean\n")));
    let script = store.write_script(
        "record.sh",
        r#"
cap="$1"
shift
pwd > "$cap/cwd"
i=0
for a in "$@"; do
  i=$((i+1))
  printf '%s' "$a" > "$cap/arg.$i"
done
printf '%s' "$i" > "$cap/argc"
cat > "$cap/stdin"
printf 'hello stdout\npartial'
printf 'hello stderr\n' >&2
printf 'drifted\n' > claim.md
exit 0
"#,
    );
    store.write_settings_command(vec![
        script.display().to_string(),
        store.capture.display().to_string(),
        "two words".to_string(),
    ]);
    let (view, mut cx) = mount_agent_view!(cx, store.root.clone());
    view.update(cx, |view, cx| {
        view.select(a.clone(), cx);
        view.select_toggle(b.clone(), cx);
    });
    let selected = view.read_with(cx, |view: &AppView, _| view.selected_ids());
    let model: Model = view.read_with(cx, |view: &AppView, _| {
        view.working_model().cloned().expect("fixture model loaded")
    });
    let note = "please check the selected decision";
    let expected_prompt =
        crate::agent::build_prompt(&model, &selected, note).expect("fixture prompt builds");

    open_composer(&view, &mut cx);
    set_composer_note(&view, &mut cx, note);
    let expected_template = format!(
        "{} {} two words",
        script.display(),
        store.capture.display()
    );
    view.read_with(cx, |view: &AppView, _| {
        assert_eq!(
            view.agent_command_template().as_deref(),
            Some(expected_template.as_str()),
            "the composer/drawer header must preview the configured command template literally"
        );
    });
    submit_agent(&view, &mut cx).expect("configured agent must spawn");
    view.read_with(cx, |view: &AppView, _| {
        assert!(view.agent_composer.is_none(), "successful spawn closes the composer");
        assert!(view.agent_is_running(), "agent must be marked running until exit is pumped");
        assert_eq!(
            view.agent_status(),
            Some(AgentStatus::Running),
            "status starts running"
        );
        assert!(view.drawer_open, "successful spawn opens the drawer");
        assert_eq!(view.drawer_tab, DrawerTab::Agent, "drawer switches to Agent");
        assert_eq!(
            view.agent_command_template().as_deref(),
            Some(expected_template.as_str()),
            "Agent tab header retains the command template"
        );
    });

    wait_until(&view, &mut cx, "agent exit", |view| {
        matches!(
            view.agent_status(),
            Some(AgentStatus::Exited { code: Some(0), cancelled: false })
        )
    });
    view.read_with(cx, |view: &AppView, _| {
        assert!(!view.agent_is_running(), "running flag clears after exit");
        assert_eq!(view.drawer_tab, DrawerTab::Agent, "drawer stays on Agent");
        assert!(view.drawer_open, "drawer remains open after exit");
        let log = view.agent_log_text();
        assert!(
            log.contains("hello stdout"),
            "stdout must appear in the Agent log: {log:?}"
        );
        assert!(
            log.contains("partial"),
            "partial output without a trailing newline must be flushed on finish: {log:?}"
        );
        assert!(
            log.contains("[stderr] hello stderr"),
            "stderr must appear prefixed in the Agent log: {log:?}"
        );
        assert!(
            !log.contains("clean"),
            "claimed file contents must never be embedded in the log: {log:?}"
        );
    });

    let cwd = fs::read_to_string(store.capture.join("cwd")).expect("captured cwd");
    assert_eq!(
        fs::canonicalize(cwd.trim()).expect("canonical captured cwd"),
        fs::canonicalize(&store.root).expect("canonical root"),
        "agent process cwd must be the store root"
    );
    assert_eq!(
        fs::read_to_string(store.capture.join("argc")).expect("captured argc"),
        "1",
        "config arguments after the script must arrive literally, one argv per element"
    );
    assert_eq!(
        fs::read_to_string(store.capture.join("arg.1")).expect("captured first arg"),
        "two words",
        "an argv element containing spaces stays one literal argv token"
    );
    assert_eq!(
        fs::read_to_string(store.capture.join("stdin")).expect("captured stdin prompt"),
        expected_prompt,
        "without a {{prompt}} placeholder the full built prompt must arrive on stdin"
    );

    // Exit must always trigger a store reload: the script drifted claim.md.
    wait_until(&view, &mut cx, "reload after exit to see claim drift", |view| {
        view.working_model()
            .and_then(|model| model.nodes.get(&b))
            .is_some_and(|node| node.bad.drift > 0)
    });

    // A successful spawn discards the draft: reopening the composer starts empty.
    open_composer(&view, &mut cx);
    assert_eq!(
        composer_note_text(&view, &mut cx),
        "",
        "successful spawn must discard the old draft"
    );
    close_composer(&view, &mut cx);
}

#[gpui::test]
fn stage_c2_prompt_placeholder_is_one_argv_token_without_shell_expansion(
    cx: &mut gpui::TestAppContext,
) {
    init(cx);
    let store = AgentStore::new("placeholder");
    let node = "z".repeat(32);
    store.write_node(&node, "Alpha", None);
    let script = store.write_script(
        "args.sh",
        r#"
cap="$1"
shift
pwd > "$cap/cwd"
i=0
for a in "$@"; do
  i=$((i+1))
  printf '%s' "$a" > "$cap/arg.$i"
done
printf '%s' "$i" > "$cap/argc"
exit 0
"#,
    );
    store.write_settings_command(vec![
        script.display().to_string(),
        store.capture.display().to_string(),
        "{prompt}".to_string(),
        "fixed; with spaces".to_string(),
    ]);
    let (view, mut cx) = mount_agent_view!(cx, store.root.clone());
    view.update(cx, |view, cx| view.select(node.clone(), cx));
    let selected = view.read_with(cx, |view: &AppView, _| view.selected_ids());
    let model = view.read_with(cx, |view: &AppView, _| {
        view.working_model().cloned().expect("fixture model")
    });
    let note = "keep $(touch pwned) `touch pwned2` ; echo injected | cat literally";
    let expected_prompt =
        crate::agent::build_prompt(&model, &selected, note).expect("fixture prompt builds");

    open_composer(&view, &mut cx);
    set_composer_note(&view, &mut cx, note);
    view.read_with(cx, |view: &AppView, _| {
        let template = view.agent_command_template().expect("template preview");
        assert!(
            template.contains("{prompt}"),
            "the preview must show the placeholder literally: {template:?}"
        );
        assert!(
            !template.contains(note),
            "the preview must not substitute the full prompt into the argv display: {template:?}"
        );
    });
    submit_agent(&view, &mut cx).expect("configured agent must spawn");
    wait_until(&view, &mut cx, "placeholder agent exit", |view| {
        matches!(
            view.agent_status(),
            Some(AgentStatus::Exited { code: Some(0), cancelled: false })
        )
    });

    assert_eq!(
        fs::read_to_string(store.capture.join("argc")).expect("captured argc"),
        "2",
        "{{prompt}} must become exactly one argv token"
    );
    assert_eq!(
        fs::read_to_string(store.capture.join("arg.1")).expect("prompt argv token"),
        expected_prompt,
        "the whole rendered prompt must arrive unchanged as one argv token"
    );
    assert_eq!(
        fs::read_to_string(store.capture.join("arg.2")).expect("second literal arg"),
        "fixed; with spaces",
        "later argv elements stay literal single tokens"
    );
    let cwd = fs::read_to_string(store.capture.join("cwd")).expect("captured cwd");
    assert_eq!(
        fs::canonicalize(cwd.trim()).expect("canonical cwd"),
        fs::canonicalize(&store.root).expect("canonical root")
    );
    for injected in ["pwned", "pwned2"] {
        assert!(
            !store.root.join(injected).exists() && !store.capture.join(injected).exists(),
            "shell metacharacters in the note must never execute (found {injected})"
        );
    }
}

#[gpui::test]
fn stage_c2_cancel_kills_sleeping_agent_preserves_output_and_reloads(
    cx: &mut gpui::TestAppContext,
) {
    init(cx);
    let store = AgentStore::new("cancel");
    let node = "z".repeat(32);
    store.write_node(&node, "Alpha", Some(("claim.md", "clean\n")));
    let script = store.write_script(
        "sleepy.sh",
        r#"
cap="$1"
printf 'before cancel\n'
printf 'started\n' > "$cap/started"
printf 'cancel-drift\n' > claim.md
sleep 30
"#,
    );
    store.write_settings_command(vec![
        script.display().to_string(),
        store.capture.display().to_string(),
    ]);
    let (view, mut cx) = mount_agent_view!(cx, store.root.clone());
    view.update(cx, |view, cx| view.select(node.clone(), cx));
    open_composer(&view, &mut cx);
    set_composer_note(&view, &mut cx, "long task");
    view.update(cx, |view, _| view.agent_quit_armed = true);
    submit_agent(&view, &mut cx).expect("sleeping agent spawns");
    view.read_with(cx, |view: &AppView, _| {
        assert!(
            !view.agent_quit_armed,
            "starting a new run must reset any quit-warning arming"
        );
        assert!(view.agent_is_running());
    });
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        pump_agent(&view, &mut cx);
        let started = store.capture.join("started").exists();
        let log = view.read_with(cx, |view: &AppView, _| view.agent_log_text());
        if started && log.contains("before cancel") {
            break;
        }
        assert!(Instant::now() < deadline, "sleeping agent did not start; log={log:?}");
        std::thread::sleep(Duration::from_millis(5));
    }
    view.update(cx, |view, cx| view.cancel_agent(cx));
    view.update(cx, |view, _| view.agent_quit_armed = true);
    wait_until(&view, &mut cx, "cancelled agent exit", |view| {
        !view.agent_is_running()
    });
    view.read_with(cx, |view: &AppView, _| {
        assert!(
            matches!(
                view.agent_status(),
                Some(AgentStatus::Exited { cancelled: true, .. })
            ),
            "cancel must be traced from the exit event: {:?}",
            view.agent_status()
        );
        assert!(
            !view.agent_quit_armed,
            "finishing a cancelled run must reset quit-warning arming"
        );
        let log = view.agent_log_text();
        assert!(
            log.contains("before cancel"),
            "partial output must be preserved after cancel: {log:?}"
        );
        assert_eq!(view.drawer_tab, DrawerTab::Agent, "cancel leaves the drawer on Agent");
    });
    // Cancelling after exit is a harmless no-op.
    let before = agent_status(&view, &mut cx);
    view.update(cx, |view, cx| view.cancel_agent(cx));
    pump_agent(&view, &mut cx);
    assert_eq!(
        agent_status(&view, &mut cx),
        before,
        "cancel after exit must not clear or rewrite the final status"
    );
    wait_until(&view, &mut cx, "reload after cancelled exit", |view| {
        view.working_model()
            .and_then(|model| model.nodes.get(&node))
            .is_some_and(|node| node.bad.drift > 0)
    });
}

#[gpui::test]
fn stage_c2_running_agent_blocks_second_run_and_deccy_actions_until_exit(
    cx: &mut gpui::TestAppContext,
) {
    init(cx);
    let store = AgentStore::new("exclusive");
    let node = "z".repeat(32);
    store.write_node(&node, "Alpha", None);
    let script = store.write_script(
        "exclusive.sh",
        r#"
cap="$1"
printf 'run\n' >> "$cap/starts"
printf 'ready\n' > "$cap/ready"
sleep 30
"#,
    );
    store.write_settings_command(vec![
        script.display().to_string(),
        store.capture.display().to_string(),
    ]);
    let deccy_marker = store.capture.join("deccy-runs");
    let deccy_script = store.write_script(
        "deccy.sh",
        &format!(
            "printf 'action\\n' >> \"{}\"\nexit 0",
            deccy_marker.display()
        ),
    );
    let (view, mut cx) = mount_agent_view!(cx, store.root.clone());
    view.update(cx, |view, cx| {
        view.select(node.clone(), cx);
        view.deccy_bin = Some(deccy_script.clone());
    });
    open_composer(&view, &mut cx);
    set_composer_note(&view, &mut cx, "first");
    submit_agent(&view, &mut cx).expect("first agent spawns");
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        pump_agent(&view, &mut cx);
        if store.capture.join("ready").exists() {
            break;
        }
        assert!(Instant::now() < deadline, "first agent did not become ready");
        std::thread::sleep(Duration::from_millis(5));
    }

    // UI-triggered deccy actions are refused while the agent runs.
    view.update(cx, |view, cx| view.start_actions(vec![crate::actions::Action::Validate], cx));
    cx.run_until_parked();
    view.read_with(cx, |view: &AppView, _| {
        assert!(view.action_task.is_none(), "action task must not start during an agent run");
        assert!(view.running.is_none(), "no stale deccy running label may be set");
        assert!(view.runs.is_empty(), "refused action must not append a run log");
    });
    assert!(!deccy_marker.exists(), "refused action must not execute the deccy binary");

    // A second agent cannot start while the first is running.
    open_composer(&view, &mut cx);
    set_composer_note(&view, &mut cx, "second");
    assert!(
        submit_agent(&view, &mut cx).is_err(),
        "Run must be unavailable while another agent is running"
    );
    assert_eq!(
        fs::read_to_string(store.capture.join("starts")).expect("starts log"),
        "run\n",
        "a second process must not be spawned"
    );
    view.read_with(cx, |view: &AppView, _| {
        assert_eq!(
            view.agent_status(),
            Some(AgentStatus::Running),
            "the first agent keeps running"
        );
    });

    view.update(cx, |view, cx| view.cancel_agent(cx));
    wait_until(&view, &mut cx, "first agent exit after cancel", |view| {
        !view.agent_is_running()
    });
    view.read_with(cx, |view: &AppView, _| {
        assert!(view.running.is_none(), "agent exit must not leave a stale running label");
    });

    // Once the agent has exited, deccy actions are allowed again.
    view.update(cx, |view, cx| {
        view.start_actions(vec![crate::actions::Action::Validate], cx);
    });
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        cx.run_until_parked();
        if view.read_with(cx, |view: &AppView, _| !view.runs.is_empty()) {
            break;
        }
        assert!(Instant::now() < deadline, "actions must resume after agent exit");
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(deccy_marker.exists(), "allowed action must execute the deccy binary");
    view.read_with(cx, |view: &AppView, _| {
        assert!(view.runs.iter().any(|run| run.label.contains("validate")));
        assert!(view.running.is_none());
    });
}

// ---------------------------------------------------------------------------------------------
// Judge C2 follow-up tests: observable behaviour gaps.

fn draw_visual(cx: &mut gpui::VisualTestContext) {
    use gpui::test::TestWindowExt as _;
    cx.update(|window, cx| {
        window.render_frame(cx);
    });
    cx.run_until_parked();
}

/// Centre a card in the pane before interacting with it so no overlay (right rail during
/// a selection, or the diff left pane) sits over the card under test.
fn centre_card_in_pane(view: &Entity<AppView>, cx: &mut gpui::VisualTestContext, id: &str) {
    cx.update(|window, cx| {
        view.update(cx, |view, cx| view.centre_on(id, window, cx));
    });
    draw_visual(cx);
}

fn rendered_card_centre(
    cx: &mut gpui::VisualTestContext,
    view: &Entity<AppView>,
    id: &str,
) -> gpui::Point<gpui::Pixels> {
    view.read_with(cx, |view: &AppView, _| {
        let pane = view
            .graph_pane_bounds
            .expect("the graph pane must have measured its bounds");
        let card = view
            .layout
            .as_ref()
            .and_then(|layout| layout.cards.iter().find(|card| card.id == id))
            .unwrap_or_else(|| panic!("card {id:?} not laid out"));
        let (x, y) = view.viewport.screen((card.rect.x, card.rect.y));
        let width = card.rect.w * view.viewport.zoom;
        let height = card.rect.h * view.viewport.zoom;
        gpui::point(
            gpui::px(f32::from(pane.origin.x) + x + width * 0.5),
            gpui::px(f32::from(pane.origin.y) + y + height * 0.5),
        )
    })
}

fn open_card_context_menu(
    view: &Entity<AppView>,
    cx: &mut gpui::VisualTestContext,
    id: &str,
) -> Vec<String> {
    centre_card_in_pane(view, cx, id);
    let at = rendered_card_centre(cx, view, id);
    cx.simulate_mouse_down(at, gpui::MouseButton::Right, Default::default());
    cx.simulate_mouse_up(at, gpui::MouseButton::Right, Default::default());
    cx.run_until_parked();
    let _ = rendered_text_lines(cx);
    rendered_text_lines(cx)
}

fn activate_first_card_menu_item(cx: &mut gpui::VisualTestContext) {
    cx.simulate_keystrokes("down enter");
    cx.run_until_parked();
}

fn dismiss_card_menu(cx: &mut gpui::VisualTestContext) {
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    let _ = rendered_text_lines(cx);
}

fn rendered_text_lines(cx: &mut gpui::VisualTestContext) -> Vec<String> {
    use gpui::test::{TestQueryExt as _, TestWindowExt as _};
    cx.update(|window, cx| {
        window.render_frame(cx);
    });
    cx.update(|window, _| {
        let mut strings: Vec<String> = gpui::base::test_support::texts(window)
            .iter()
            .map(|text| text.text().to_owned())
            .collect();
        for element in window.elements() {
            for string in [
                element.value(),
                element.label(),
                element.description(),
                element.placeholder(),
            ]
            .into_iter()
            .flatten()
            {
                strings.push(string.to_owned());
            }
        }
        strings
    })
}

#[gpui::test]
fn stage_c2_card_context_menu_ask_agent_targets_selection_or_clicked_card(
    cx: &mut gpui::TestAppContext,
) {
    init(cx);
    let store = AgentStore::new("card-ask");
    let a = "x".repeat(32);
    let b = "y".repeat(32);
    let c = "z".repeat(32);
    store.write_node(&a, "Alpha", None);
    store.write_node(&b, "Beta", None);
    store.write_node(&c, "Gamma", None);
    // Deliberately no agent config: ask agent stays clickable so the composer can explain it.
    let (view, mut cx) = mount_agent_view!(cx, store.root.clone());
    draw_visual(&mut cx);
    view.update(cx, |view, cx| {
        view.select(a.clone(), cx);
        view.select_toggle(b.clone(), cx);
        cx.notify();
    });
    draw_visual(&mut cx);
    // Centre card `a` before snapshotting the viewport: opening the menu right-clicks the
    // card's rendered centre after centring it, so the baseline must be the state just
    // before the right-click rather than the pre-centring pan.
    centre_card_in_pane(&view, &mut cx, &a);
    let before = view.read_with(cx, |view: &AppView, _| {
        (
            view.selected.clone(),
            view.selected_ids(),
            view.selection.anchor().map(str::to_string),
            view.card_drag.is_some(),
            view.viewport.pan,
            view.search.active,
        )
    });
    assert_eq!(before.1, vec![a.clone(), b.clone()], "premise: a and b selected");

    // Right-clicking a selected card shows the whole selection count; right-click itself
    // does not alter selection, drag, pan or search.
    let lines = open_card_context_menu(&view, &mut cx, &a);
    assert!(
        lines.iter().any(|text| text.contains("ask agent (2)")),
        "right-clicking a card in the selection must label ask agent with the selection count (2): {lines:?}"
    );
    view.read_with(cx, |view: &AppView, _| {
        assert_eq!(view.selected, before.0);
        assert_eq!(view.selected_ids(), before.1);
        assert_eq!(view.selection.anchor().map(str::to_string), before.2);
        assert_eq!(view.card_drag.is_some(), before.3);
        assert_eq!(view.viewport.pan, before.4);
        assert_eq!(view.search.active, before.5);
    });
    // Activating it (first item) opens the composer without changing the selection; it
    // works even though no agent command is configured.
    activate_first_card_menu_item(&mut cx);
    view.read_with(cx, |view: &AppView, _| {
        assert!(
            view.agent_composer.is_some(),
            "ask agent must open the composer even without a configured agent command"
        );
        assert_eq!(view.selected_ids(), vec![a.clone(), b.clone()]);
        assert_eq!(view.selected.as_deref(), Some(b.as_str()));
    });
    close_composer(&view, &mut cx);
    draw_visual(&mut cx);

    // Right-clicking a card outside the selection labels ask agent (1); activating it
    // replaces the prior selection with just that card before opening the composer.
    let lines = open_card_context_menu(&view, &mut cx, &c);
    assert!(
        lines.iter().any(|text| text.contains("ask agent (1)")),
        "right-clicking an unselected card must label ask agent (1): {lines:?}"
    );
    view.read_with(cx, |view: &AppView, _| {
        assert_eq!(
            view.selected_ids(),
            vec![a.clone(), b.clone()],
            "right-clicking an unselected card must not change the selection before activation"
        );
    });
    activate_first_card_menu_item(&mut cx);
    view.read_with(cx, |view: &AppView, _| {
        assert!(view.agent_composer.is_some(), "ask agent must open the composer");
        assert_eq!(
            view.selected_ids(),
            vec![c.clone()],
            "activating ask agent on an unselected card must select just that clicked card"
        );
        assert_eq!(view.selected.as_deref(), Some(c.as_str()));
        assert_eq!(view.selection.anchor(), Some(c.as_str()));
    });
    close_composer(&view, &mut cx);
}

fn inject_diff_state(
    view: &Entity<AppView>,
    cx: &mut gpui::VisualTestContext,
    to: crate::diff_engine::DiffSide,
    answered: bool,
) {
    let request = crate::diff_engine::DiffRequest {
        from: crate::diff_engine::DiffSide::WorkingTree,
        to: to.clone(),
    };
    let result = answered.then(|| {
        std::rc::Rc::new(crate::diff_engine::DiffResult {
            from: crate::diff_engine::DiffSide::WorkingTree,
            to,
            graph: deccy::diff::diff(&deccy::diff::Snapshot::new(), &deccy::diff::Snapshot::new()),
            from_snapshot: deccy::diff::Snapshot::new(),
            to_snapshot: deccy::diff::Snapshot::new(),
            marks: std::collections::BTreeMap::new(),
        })
    });
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.diff = Some(crate::diff_view::DiffState {
                request,
                result,
                error: None,
                running: !answered,
                generation: 0,
                overlay: true,
                history_target: None,
                revisions: None,
                resolve_default: false,
                text: Default::default(),
            });
            cx.notify();
        });
    });
    draw_visual(cx);
}

#[gpui::test]
fn judge_c2_card_context_menu_ask_agent_is_absent_in_diff_and_revision_modes(
    cx: &mut gpui::TestAppContext,
) {
    init(cx);
    let store = AgentStore::new("diff-card-ask");
    let node = "z".repeat(32);
    store.write_node(&node, "Alpha", None);
    store.write_settings_command(vec!["/bin/true".into()]);
    let (view, mut cx) = mount_agent_view!(cx, store.root.clone());
    draw_visual(&mut cx);
    view.update(cx, |view, cx| {
        view.select(node.clone(), cx);
        cx.notify();
    });
    draw_visual(&mut cx);

    let plain = open_card_context_menu(&view, &mut cx, &node);
    assert!(
        plain.iter().any(|text| text.contains("ask agent (1)")),
        "premise: the plain working-tree card menu must offer ask agent for the selection: {plain:?}"
    );
    dismiss_card_menu(&mut cx);

    // A working-tree comparison is still diff mode: ask agent must be absent there too.
    inject_diff_state(
        &view,
        &mut cx,
        crate::diff_engine::DiffSide::WorkingTree,
        true,
    );
    let working_tree_diff = open_card_context_menu(&view, &mut cx, &node);
    assert!(
        !working_tree_diff.iter().any(|text| text.contains("ask agent")),
        "diff mode (even a working-tree comparison) must not offer ask agent on the card menu: {working_tree_diff:?}"
    );
    dismiss_card_menu(&mut cx);

    view.update(cx, |view, cx| view.close_diff(cx));
    draw_visual(&mut cx);
    let plain_again = open_card_context_menu(&view, &mut cx, &node);
    assert!(
        plain_again.iter().any(|text| text.contains("ask agent (1)")),
        "leaving diff mode must restore the card menu's ask-agent item: {plain_again:?}"
    );
    dismiss_card_menu(&mut cx);

    // A revision basis never offers ask agent either.
    inject_diff_state(
        &view,
        &mut cx,
        crate::diff_engine::DiffSide::Revision("revision-under-test".to_string()),
        true,
    );
    let revision = open_card_context_menu(&view, &mut cx, &node);
    assert!(
        !revision.iter().any(|text| text.contains("ask agent")),
        "a revision basis must not offer ask agent on the card menu: {revision:?}"
    );
}

#[gpui::test]
fn judge_c2_quit_warning_is_visible_while_running_and_cleared_on_exit(
    cx: &mut gpui::TestAppContext,
) {
    init(cx);
    let store = AgentStore::new("quit-warning");
    let node = "z".repeat(32);
    store.write_node(&node, "Alpha", None);
    let session = crate::agent_run::AgentSession::spawn(
        &store.root,
        &["/bin/true".to_string()],
        None,
    )
    .expect("spawn short-lived agent");
    let (view, mut cx) = mount_agent_view!(cx, store.root.clone());
    view.update(cx, |view, cx| {
        view.agent_session = Some(session);
        view.agent_status = Some(AgentStatus::Running);
        view.agent_quit_armed = true;
        view.notice = Some("agent running — ⌘q again to quit".into());
        cx.notify();
    });
    let running_texts = rendered_text_lines(&mut cx);
    assert!(
        running_texts
            .iter()
            .any(|text| text.contains("⌘q again to quit")),
        "the first quit with a running agent must show its `agent running — ⌘q again to quit` warning; the status bar hid it behind `running agent`: {running_texts:?}"
    );

    wait_until(&view, &mut cx, "agent exit", |view| {
        !view.agent_is_running()
    });
    let exited_texts = rendered_text_lines(&mut cx);
    assert!(
        !exited_texts.iter().any(|text| {
            text.contains("agent running") || text.contains("⌘q again to quit")
        }),
        "after the agent exits, the quit warning and running label must not linger: {exited_texts:?}"
    );
    view.read_with(cx, |view: &AppView, _| {
        assert!(
            view.notice
                .as_deref()
                .is_none_or(|notice| !notice.contains("agent running")),
            "pump_agent must clear the stale agent quit-warning notice on exit: {:?}",
            view.notice
        );
    });
}

#[gpui::test]
fn judge_c2_composer_preview_follows_current_config_after_a_prior_run(
    cx: &mut gpui::TestAppContext,
) {
    init(cx);
    let store = AgentStore::new("preview-stale");
    let node = "z".repeat(32);
    store.write_node(&node, "Alpha", None);
    store.write_settings_command(vec!["/bin/true".into()]);
    let (view, mut cx) = mount_agent_view!(cx, store.root.clone());
    view.update(cx, |view, cx| view.select(node.clone(), cx));
    open_composer(&view, &mut cx);
    set_composer_note(&view, &mut cx, "first run");
    submit_agent(&view, &mut cx).expect("first run spawns");
    wait_until(&view, &mut cx, "first run exit", |view| {
        !view.agent_is_running()
    });

    store.write_settings_command(vec!["/opt/new-agent".into(), "--quiet".into()]);
    view.update(cx, |view, cx| view.reload(cx));
    wait_until(&view, &mut cx, "reload new agent config", |view| {
        view.settings
            .agent
            .as_ref()
            .and_then(|agent| agent.command.first())
            .is_some_and(|program| program == "/opt/new-agent")
    });

    // The composer's command preview is plain painted text, not an observed widget;
    // pin the wiring that it reads the live configured command rather than the
    // last-run template retained for the Agent drawer header.
    let panels = production_source("panels.rs");
    let composer = function_source(&panels, "fn render_agent_composer(");
    assert!(
        !composer.contains("agent_command_template("),
        "the composer preview must follow the current `agent` config after a prior run, not reuse the Agent drawer's last-run `agent_command_template()`: {composer:?}"
    );
    assert!(
        composer.contains("settings.agent") || composer.contains("composer_command"),
        "the composer preview must derive from the current configured command: {composer:?}"
    );
    open_composer(&view, &mut cx);
    close_composer(&view, &mut cx);
}

#[gpui::test]
fn judge_c2_composer_error_clears_when_config_becomes_valid_mid_composer(
    cx: &mut gpui::TestAppContext,
) {
    init(cx);
    let store = AgentStore::new("stale-error");
    let node = "z".repeat(32);
    store.write_node(&node, "Alpha", None);
    let (view, mut cx) = mount_agent_view!(cx, store.root.clone());
    view.update(cx, |view, cx| view.select(node.clone(), cx));
    open_composer(&view, &mut cx);
    set_composer_note(&view, &mut cx, "keep me");
    let missing = submit_agent(&view, &mut cx).expect_err("missing config must block");
    assert!(missing.contains("no agent configured"), "premise: {missing:?}");

    store.write_settings_command(vec!["/bin/true".into()]);
    view.update(cx, |view, cx| view.reload(cx));
    wait_until(&view, &mut cx, "reload valid config", |view| {
        view.settings.agent.is_some() && view.settings.agent_error.is_none()
    });
    view.read_with(cx, |view: &AppView, _| {
        assert!(
            view.agent_composer_error()
                .as_deref()
                .is_none_or(|error| !error.contains("no agent configured")),
            "a missing-config error from an earlier blocked submit must clear once settings reload a valid agent config: {:?}",
            view.agent_composer_error()
        );
    });
    assert_eq!(
        composer_note_text(&view, &mut cx),
        "keep me",
        "the draft note must survive the settings reload"
    );
    close_composer(&view, &mut cx);
}
