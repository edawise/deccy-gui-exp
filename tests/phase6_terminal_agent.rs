//! Phase 6 acceptance: terminal, agent and CLI outputs.
//!
//! These tests drive the real binary headlessly (`--tree`, `--script`, `--scene`,
//! `--realtime`) against the `/deccy-new` fixture and inspect the emitted element
//! tree as JSON. They encode behaviour rather than styling: a real shell running
//! in a PTY, real `deccy` CLI action output, and a real agent process streaming
//! into the drawer.
//!
//! Stable keys the Phase 6 UI must provide are named in failure messages:
//! `terminal-pane` for the PTY body, `terminal-scroll-bottom` for the
//! scrollback control, and `agent-cancel` for cancelling a running agent.
//!
//! Long-running work (PTY output, CLI workers, agent processes) is given wall
//! time with `--realtime` and a trailing `mark` event; short state changes use
//! the deterministic virtual clock.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

use serde_json::{json, Value};

const FIXTURE_STORE: &str = "/deccy-new";
const VIEWPORT: &str = "1440x900";

static TEMP_COUNTER: AtomicUsize = AtomicUsize::new(0);

// ---------------------------------------------------------------------------
// Headless driver
// ---------------------------------------------------------------------------

/// A unique scratch directory removed when the test ends (also on panic).
struct Scratch {
    path: PathBuf,
}

impl Scratch {
    fn new(label: &str) -> Self {
        let n = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "deccy-gui-phase6-{label}-{}-{n}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create scratch directory");
        Self { path }
    }

    fn file(&self, name: &str) -> PathBuf {
        self.path.join(name)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn run_env(args: &[String], envs: &[(&str, &str)]) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_deccy-gui"));
    command.args(args);
    for (key, value) in envs {
        command.env(key, value);
    }
    command.output().expect("run deccy-gui binary")
}

/// Run the binary with `--tree` plus `args` and return the element tree JSON.
fn tree_with(scratch: &Scratch, name: &str, args: &[String], envs: &[(&str, &str)]) -> String {
    let tree = scratch.file(name);
    let mut argv = vec!["--tree".to_string(), tree.to_string_lossy().into_owned()];
    argv.extend(args.iter().cloned());
    let out = run_env(&argv, envs);
    assert!(
        out.status.success(),
        "deccy-gui --tree exited with {:?}\nargs: {args:?}\nstderr:\n{}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );
    let text = fs::read_to_string(&tree).expect("read the written element tree");
    assert!(
        text.contains("\"elements\""),
        "element tree has no elements array: {text}"
    );
    text
}

/// Render the tree after replaying `script`, with `extra` flags (`--scene`,
/// `--realtime`, …) and `envs` for the child process.
fn script_tree(
    scratch: &Scratch,
    name: &str,
    script: &str,
    store: &Path,
    extra: &[&str],
    envs: &[(&str, &str)],
) -> String {
    let path = scratch.file(&format!("{name}.script.json"));
    fs::write(&path, script).expect("write the input script");
    let mut args = vec![
        "--script".to_string(),
        path.to_string_lossy().into_owned(),
        "--size".to_string(),
        VIEWPORT.to_string(),
    ];
    args.extend(extra.iter().map(|flag| flag.to_string()));
    args.push(store.to_string_lossy().into_owned());
    tree_with(scratch, &format!("{name}.tree.json"), &args, envs)
}

// ---------------------------------------------------------------------------
// Tree helpers
// ---------------------------------------------------------------------------

fn elements(tree: &str) -> Vec<Value> {
    let value: Value = serde_json::from_str(tree).expect("the tree is JSON");
    value["elements"]
        .as_array()
        .expect("the tree has an elements array")
        .clone()
}

fn element_key(element: &Value) -> Option<&str> {
    element.get("key").and_then(Value::as_str)
}

fn rect_of(element: &Value) -> Option<[f32; 4]> {
    let rect = element.get("rect")?.as_array()?;
    Some([
        rect.first()?.as_f64()? as f32,
        rect.get(1)?.as_f64()? as f32,
        rect.get(2)?.as_f64()? as f32,
        rect.get(3)?.as_f64()? as f32,
    ])
}

fn has_key(tree: &str, key: &str) -> bool {
    elements(tree)
        .iter()
        .any(|element| element_key(element) == Some(key))
}

fn assert_key(tree: &str, key: &str) {
    assert!(
        has_key(tree, key),
        "expected a keyed element {key:?}\ntree (truncated):\n{}",
        truncate(tree, 4000)
    );
}

fn assert_no_key(tree: &str, key: &str) {
    assert!(
        !has_key(tree, key),
        "did not expect a keyed element {key:?}\ntree (truncated):\n{}",
        truncate(tree, 4000)
    );
}

fn rect_by_key(tree: &str, key: &str) -> Option<[f32; 4]> {
    elements(tree)
        .iter()
        .find(|element| element_key(element) == Some(key))
        .and_then(rect_of)
}

/// Loose, case-insensitive substring check over the raw tree JSON.
fn assert_mentions(tree: &str, needle: &str) {
    let haystack = tree.to_lowercase();
    let needle_lower = needle.to_lowercase();
    assert!(
        haystack.contains(&needle_lower),
        "expected the element tree to mention {needle:?}\ntree (truncated):\n{}",
        truncate(tree, 5000)
    );
}

fn assert_not_mentions(tree: &str, needle: &str) {
    assert!(
        !tree.to_lowercase().contains(&needle.to_lowercase()),
        "did not expect the element tree to mention {needle:?}\ntree (truncated):\n{}",
        truncate(tree, 5000)
    );
}

fn rect_of_text(tree: &str, wanted: &str) -> Option<[f32; 4]> {
    elements(tree)
        .iter()
        .find(|element| element.get("text").and_then(Value::as_str) == Some(wanted))
        .and_then(rect_of)
}

fn centre_of(rect: &[f32; 4]) -> (f32, f32) {
    (rect[0] + rect[2] / 2.0, rect[1] + rect[3] / 2.0)
}

fn truncate(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_string();
    }
    let half = max / 2;
    let head: String = text.chars().take(half).collect();
    let tail: String = text
        .chars()
        .rev()
        .take(half)
        .collect::<String>()
        .chars()
        .rev()
        .collect();
    format!("{head}\n…[truncated]…\n{tail}")
}

// ---------------------------------------------------------------------------
// Fixtures
// ---------------------------------------------------------------------------

/// Copy the fixture store's data into a scratch store and write our own
/// `settings.json` (or none). The mounted fixture is read-only and its settings
/// are not ours to depend on.
fn fixture_store_with_settings(scratch: &Scratch, settings: Option<&str>) -> PathBuf {
    let store = scratch.file("store");
    let deccy = store.join(".deccy");
    fs::create_dir_all(&deccy).expect("create scratch store");
    let fixture = Path::new(FIXTURE_STORE).join(".deccy");
    for name in ["format", "nodes", "rationale"] {
        let from = fixture.join(name);
        if from.is_file() {
            fs::copy(&from, deccy.join(name)).expect("copy fixture file");
        } else if from.is_dir() {
            let to = deccy.join(name);
            fs::create_dir_all(&to).expect("create scratch store subdirectory");
            for entry in fs::read_dir(&from)
                .expect("read fixture directory")
                .flatten()
            {
                let path = entry.path();
                if path.is_file() {
                    let name = path.file_name().expect("fixture entry has a name");
                    fs::copy(&path, to.join(name)).expect("copy fixture entry");
                }
            }
        }
    }
    if let Some(settings) = settings {
        fs::write(deccy.join("settings.json"), settings).expect("write scratch settings");
    }
    store
}

fn agent_settings(command: &[&str]) -> String {
    json!({ "agent": { "command": command } }).to_string()
}

/// The `deccy` CLI used by the action tests: the installed absolute path when
/// present, otherwise whatever the PATH resolves.
fn deccy_bin() -> String {
    let installed = Path::new("/usr/local/bin/deccy");
    if installed.is_file() {
        installed.to_string_lossy().into_owned()
    } else {
        "deccy".to_string()
    }
}

/// An executable stand-in for `deccy` that prints both streams and exits 3.
fn fake_deccy(scratch: &Scratch) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let path = scratch.file("fake-deccy");
    fs::write(
        &path,
        "#!/bin/sh\nprintf 'FAKE_STDOUT\\n'\nprintf 'FAKE_STDERR\\n' >&2\nexit 3\n",
    )
    .expect("write fake deccy");
    let mut permissions = fs::metadata(&path)
        .expect("fake deccy metadata")
        .permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(&path, permissions).expect("make fake deccy executable");
    path
}

fn tap_key(at: f64, key: &str) -> Value {
    json!({ "t": at, "type": "tap", "key": key })
}

fn mark(at: f64) -> Value {
    json!({ "t": at, "type": "mark", "name": "settled" })
}

// ---------------------------------------------------------------------------
// 1. Outputs: CLI actions
// ---------------------------------------------------------------------------

/// `v` runs a real `deccy validate`: the drawer opens on Outputs with the
/// argv, exit code, stdout and a success header. Switching tabs and back keeps
/// the log.
#[test]
fn outputs_shows_a_real_validate_run_and_tabs_keep_it() {
    let scratch = Scratch::new("outputs-validate");
    let bin = deccy_bin();
    let script = json!([
        { "t": 0.1, "type": "key", "name": "v" },
        mark(1.6),
        tap_key(1.8, "drawer-tab-Agent"),
        tap_key(2.0, "drawer-tab-Outputs"),
        mark(2.2),
    ])
    .to_string();
    let tree = script_tree(
        &scratch,
        "validate",
        &script,
        Path::new(FIXTURE_STORE),
        &["--realtime", "--deccy-bin", &bin],
        &[],
    );

    assert_key(&tree, "drawer-tab-Outputs");
    assert_mentions(&tree, "$ validate");
    assert_mentions(&tree, "validate · exit 0");
    assert_mentions(&tree, "valid 0 problems");
    // The tab round-trip kept the run in the Outputs log.
    assert_mentions(&tree, "valid 0 problems");
}

/// A failing CLI action records its non-zero exit code and both streams.
#[test]
fn failing_action_reports_exit_code_and_both_streams() {
    let scratch = Scratch::new("outputs-failure");
    let fake = fake_deccy(&scratch);
    let script = json!([
        { "t": 0.1, "type": "key", "name": "v" },
        mark(1.5),
    ])
    .to_string();
    let tree = script_tree(
        &scratch,
        "failure",
        &script,
        Path::new(FIXTURE_STORE),
        &["--realtime", "--deccy-bin", fake.to_str().unwrap()],
        &[],
    );

    assert_mentions(&tree, "validate · exit 3");
    assert_mentions(&tree, "FAKE_STDOUT");
    assert_mentions(&tree, "FAKE_STDERR");
}

/// With no resolvable `deccy` binary the press reports a clear notice instead
/// of panicking or silently doing nothing.
#[test]
fn missing_deccy_binary_reports_a_notice_without_panicking() {
    let scratch = Scratch::new("outputs-missing-bin");
    let script = json!([
        tap_key(0.1, "drawer-tab-Outputs"),
        { "t": 0.4, "type": "key", "name": "v" },
        mark(0.6),
    ])
    .to_string();
    let tree = script_tree(
        &scratch,
        "missing-bin",
        &script,
        Path::new(FIXTURE_STORE),
        &["--deccy-bin", "/no/such/bin"],
        &[("PATH", "/nonexistent")],
    );

    assert_mentions(&tree, "no deccy binary found");
    assert_mentions(&tree, "no output yet");
}

// ---------------------------------------------------------------------------
// 2. Terminal: a real PTY shell
// ---------------------------------------------------------------------------

/// The Terminal tab attaches a PTY, focuses it, and typed keys reach the
/// shell: the shell's own output arrives through the poll/waker path.
#[test]
fn terminal_runs_a_typed_shell_command() {
    let scratch = Scratch::new("terminal-type");
    let script = json!([
        tap_key(0.1, "drawer-tab-Terminal"),
        { "t": 0.4, "type": "tap", "key": "terminal-pane", "wait_s": 2.0 },
        {
            "t": 0.6,
            "type": "type",
            "text": "printf 'DECCY%s\\n' _PTY_OK",
            "every": 0.01
        },
        { "t": 1.2, "type": "key", "name": "Enter" },
        mark(3.0),
    ])
    .to_string();
    let tree = script_tree(
        &scratch,
        "terminal-type",
        &script,
        Path::new(FIXTURE_STORE),
        &["--realtime"],
        &[("SHELL", "/bin/sh")],
    );

    assert_key(&tree, "terminal-pane");
    assert_mentions(&tree, "DECCY_PTY_OK");
}

/// Pasting while the terminal is focused writes the text to the PTY.
#[test]
fn terminal_pastes_into_the_pty() {
    let scratch = Scratch::new("terminal-paste");
    let script = json!([
        tap_key(0.1, "drawer-tab-Terminal"),
        { "t": 0.4, "type": "tap", "key": "terminal-pane", "wait_s": 2.0 },
        { "t": 0.6, "paste": "printf 'DECCY%s\\n' _PASTE_OK" },
        { "t": 1.0, "type": "key", "name": "Enter" },
        mark(2.6),
    ])
    .to_string();
    let tree = script_tree(
        &scratch,
        "terminal-paste",
        &script,
        Path::new(FIXTURE_STORE),
        &["--realtime"],
        &[("SHELL", "/bin/sh")],
    );

    assert_mentions(&tree, "DECCY_PASTE_OK");
}

/// Enough output to fill the scrollback, then a wheel step back: the drawer
/// offers the `↓ bottom` control keyed `terminal-scroll-bottom`.
#[test]
fn terminal_scrollback_exposes_the_bottom_control() {
    let scratch = Scratch::new("terminal-scrollback");
    let script = json!([
        tap_key(0.1, "drawer-tab-Terminal"),
        { "t": 0.4, "type": "tap", "key": "terminal-pane", "wait_s": 2.0 },
        {
            "t": 0.6,
            "type": "type",
            "text": "seq 1 120",
            "every": 0.01
        },
        { "t": 1.0, "type": "key", "name": "Enter" },
        mark(3.0),
        { "t": 3.1, "type": "wheel", "key": "terminal-pane", "dy": 120 },
        mark(3.3),
    ])
    .to_string();
    let tree = script_tree(
        &scratch,
        "terminal-scrollback",
        &script,
        Path::new(FIXTURE_STORE),
        &["--realtime"],
        &[("SHELL", "/bin/sh")],
    );

    assert_key(&tree, "terminal-pane");
    assert_key(&tree, "terminal-scroll-bottom");
    assert_mentions(&tree, "↓ bottom");
}

/// Dragging the drawer grip changes the terminal pane's height (and so the
/// PTY grid) instead of panicking or leaving a stale grid.
#[test]
fn terminal_resizes_with_the_drawer_grip() {
    let scratch = Scratch::new("terminal-resize");
    let store = Path::new(FIXTURE_STORE);
    let base = script_tree(
        &scratch,
        "resize-base",
        &json!([tap_key(0.1, "drawer-tab-Terminal"), mark(0.3)]).to_string(),
        store,
        &[],
        &[("SHELL", "/bin/sh")],
    );
    let before = rect_by_key(&base, "terminal-pane").expect("terminal pane before resize");

    let resized = script_tree(
        &scratch,
        "resize-drag",
        &json!([
            tap_key(0.1, "drawer-tab-Terminal"),
            {
                "t": 0.3,
                "type": "drag",
                "key": "drawer-grip",
                "dx": 0,
                "dy": -140,
                "dur": 0.1
            },
            mark(0.6),
        ])
        .to_string(),
        store,
        &[],
        &[("SHELL", "/bin/sh")],
    );
    let after = rect_by_key(&resized, "terminal-pane").expect("terminal pane after resize");

    assert!(
        after[3] > before[3],
        "dragging the drawer grip up must grow the terminal pane: height {} -> {}",
        before[3],
        after[3]
    );
}

/// `Ctrl+`` opens the drawer on the Terminal tab from the graph.
#[test]
fn ctrl_backtick_opens_the_terminal() {
    let scratch = Scratch::new("terminal-shortcut");
    let script = json!([
        { "t": 0.1, "type": "key", "name": "`", "ctrl": true },
        mark(0.4),
    ])
    .to_string();
    let tree = script_tree(
        &scratch,
        "terminal-shortcut",
        &script,
        Path::new(FIXTURE_STORE),
        &[],
        &[("SHELL", "/bin/sh")],
    );

    assert_key(&tree, "terminal-pane");
}

/// A shell that cannot be spawned is reported in the drawer, not as a panic.
#[test]
fn terminal_spawn_failure_is_reported() {
    let scratch = Scratch::new("terminal-spawn-failure");
    let script = json!([tap_key(0.1, "drawer-tab-Terminal"), mark(0.5),]).to_string();
    let tree = script_tree(
        &scratch,
        "terminal-spawn-failure",
        &script,
        Path::new(FIXTURE_STORE),
        &[],
        &[("SHELL", "/no/such/shell")],
    );

    let lower = tree.to_lowercase();
    assert!(
        lower.contains("/no/such/shell")
            || lower.contains("no such file")
            || lower.contains("not found")
            || lower.contains("failed to spawn"),
        "a failed PTY spawn must be explained in the drawer\ntree (truncated):\n{}",
        truncate(&tree, 4000)
    );
}

// ---------------------------------------------------------------------------
// 3. Agent composer and run
// ---------------------------------------------------------------------------

/// Open the composer from the drawer's `ask agent…` button with one selected
/// node, and return the centre of the `run agent` button.
/// Probe the composer opened from the drawer's `ask agent…` button with one
/// selected node. Returns the ask-agent point and the `run agent` point.
fn composer_points(scratch: &Scratch, store: &Path, label: &str) -> ((f32, f32), (f32, f32)) {
    let open_tab = json!([tap_key(0.1, "drawer-tab-Agent")]).to_string();
    let tab_tree = script_tree(
        scratch,
        &format!("{label}-tab"),
        &open_tab,
        store,
        &["--scene", "selection"],
        &[],
    );
    let ask = rect_of_text(&tab_tree, "ask agent…").expect(
        "the Agent drawer tab must offer an `ask agent…` control so the composer \
         can be opened from a selection",
    );
    let ask_point = centre_of(&ask);

    let open_composer = json!([
        tap_key(0.1, "drawer-tab-Agent"),
        // The drawer lays out on the next frame; press once it is on screen.
        { "t": 0.6, "type": "tap", "x": ask_point.0, "y": ask_point.1 },
    ])
    .to_string();
    let composer = script_tree(
        scratch,
        &format!("{label}-composer"),
        &open_composer,
        store,
        &["--scene", "selection"],
        &[],
    );
    assert_key(&composer, "agent-composer");
    let run = rect_of_text(&composer, "run agent")
        .expect("the agent composer must offer a `run agent` button");
    (ask_point, centre_of(&run))
}

/// A configured agent streams stdout and stderr (stderr prefixed), records a
/// non-zero exit, and leaves the composer closed on the Agent tab.
#[test]
fn agent_streams_output_and_records_exit_status() {
    let scratch = Scratch::new("agent-exit");
    let settings = agent_settings(&[
        "/bin/sh",
        "-c",
        "printf 'AGENT%s\\n' _OUT; printf 'AGENT%s\\n' _ERR >&2; exit 7",
    ]);
    let store = fixture_store_with_settings(&scratch, Some(&settings));
    let ((ax, ay), (rx, ry)) = composer_points(&scratch, &store, "agent-exit");

    let script = json!([
        tap_key(0.1, "drawer-tab-Agent"),
        { "t": 0.6, "type": "tap", "x": ax, "y": ay },
        { "t": 0.8, "type": "tap", "key": "agent-note" },
        {
            "t": 0.9,
            "type": "type",
            "text": "please inspect the selected node",
            "every": 0.005
        },
        { "t": 1.5, "type": "tap", "x": rx, "y": ry },
        mark(3.0),
    ])
    .to_string();
    let tree = script_tree(
        &scratch,
        "agent-exit-run",
        &script,
        &store,
        &["--scene", "selection", "--realtime"],
        &[],
    );

    assert_no_key(&tree, "agent-composer");
    assert_key(&tree, "drawer-tab-Agent");
    assert_mentions(&tree, "AGENT_OUT");
    assert_mentions(&tree, "[stderr] AGENT_ERR");
    assert_mentions(&tree, "exit 7 (failed)");
}

/// Cancelling a long-running agent stops its process tree; already produced
/// output is kept and the status says cancelled.
#[test]
fn agent_cancel_stops_a_long_run() {
    let scratch = Scratch::new("agent-cancel");
    let settings = agent_settings(&[
        "/bin/sh",
        "-c",
        "printf 'AGENT%s\\n' _START; sleep 30; printf 'AGENT%s\\n' _END",
    ]);
    let store = fixture_store_with_settings(&scratch, Some(&settings));
    let ((ax, ay), (rx, ry)) = composer_points(&scratch, &store, "agent-cancel");

    let script = json!([
        tap_key(0.1, "drawer-tab-Agent"),
        { "t": 0.6, "type": "tap", "x": ax, "y": ay },
        { "t": 0.8, "type": "tap", "key": "agent-note" },
        { "t": 0.9, "type": "type", "text": "run until cancelled", "every": 0.005 },
        { "t": 1.5, "type": "tap", "x": rx, "y": ry },
        mark(2.0),
        tap_key(2.1, "agent-cancel"),
        mark(3.5),
    ])
    .to_string();
    let tree = script_tree(
        &scratch,
        "agent-cancel-run",
        &script,
        &store,
        &["--scene", "selection", "--realtime"],
        &[],
    );

    assert_key(&tree, "agent-cancel");
    assert_mentions(&tree, "AGENT_START");
    assert_mentions(&tree, "cancelled");
    assert_not_mentions(&tree, "AGENT_END");
}

/// A quit request while an agent runs warns and defers instead of exiting.
#[test]
fn quit_while_agent_runs_warns_first() {
    let scratch = Scratch::new("agent-quit");
    let settings = agent_settings(&[
        "/bin/sh",
        "-c",
        "printf 'AGENT%s\\n' _START; sleep 10; printf 'AGENT%s\\n' _END",
    ]);
    let store = fixture_store_with_settings(&scratch, Some(&settings));
    let ((ax, ay), (rx, ry)) = composer_points(&scratch, &store, "agent-quit");

    let script = json!([
        tap_key(0.1, "drawer-tab-Agent"),
        { "t": 0.6, "type": "tap", "x": ax, "y": ay },
        { "t": 0.8, "type": "tap", "key": "agent-note" },
        { "t": 0.9, "type": "type", "text": "keep running", "every": 0.005 },
        { "t": 1.5, "type": "tap", "x": rx, "y": ry },
        mark(2.0),
        { "t": 2.1, "quit_request": true },
        mark(2.6),
    ])
    .to_string();
    let tree = script_tree(
        &scratch,
        "agent-quit-run",
        &script,
        &store,
        &["--scene", "selection", "--realtime"],
        &[],
    );

    assert_mentions(&tree, "quit again");
    assert_key(&tree, "agent-cancel");
}

/// The composer refuses a whitespace-only note, and explains a missing agent
/// configuration instead of running.
#[test]
fn agent_composer_blocks_empty_note_and_missing_agent() {
    let scratch = Scratch::new("agent-blockers");

    // Configured agent, whitespace note: the composer stays open and no
    // process is started.
    let store = fixture_store_with_settings(
        &scratch,
        Some(&agent_settings(&["/bin/sh", "-c", "echo SHOULD_NOT_RUN"])),
    );
    let ((ax, ay), (rx, ry)) = composer_points(&scratch, &store, "agent-blocked");
    let script = json!([
        tap_key(0.1, "drawer-tab-Agent"),
        { "t": 0.6, "type": "tap", "x": ax, "y": ay },
        { "t": 0.8, "type": "tap", "key": "agent-note" },
        { "t": 0.9, "type": "type", "text": "   ", "every": 0.01 },
        { "t": 1.2, "type": "tap", "x": rx, "y": ry },
        mark(1.4),
    ])
    .to_string();
    let tree = script_tree(
        &scratch,
        "agent-blocked-note",
        &script,
        &store,
        &["--scene", "selection"],
        &[],
    );
    assert_key(&tree, "agent-composer");
    assert_mentions(&tree, "write a note");
    // No run started: the Agent tab's cancel control never appears.
    assert_no_key(&tree, "agent-cancel");

    // No configured agent: the composer explains what is missing.
    let bare = fixture_store_with_settings(&scratch, Some("{}"));
    let open_tab = json!([tap_key(0.1, "drawer-tab-Agent")]).to_string();
    let tab_tree = script_tree(
        &scratch,
        "agent-bare-tab",
        &open_tab,
        &bare,
        &["--scene", "selection"],
        &[],
    );
    let ask = rect_of_text(&tab_tree, "ask agent…").expect("ask agent control");
    let (ax, ay) = centre_of(&ask);
    let script = json!([
        tap_key(0.1, "drawer-tab-Agent"),
        { "t": 0.6, "type": "tap", "x": ax, "y": ay },
        mark(0.9),
    ])
    .to_string();
    let tree = script_tree(
        &scratch,
        "agent-bare",
        &script,
        &bare,
        &["--scene", "selection"],
        &[],
    );
    assert_key(&tree, "agent-composer");
    assert_mentions(&tree, "no agent configured");
}
