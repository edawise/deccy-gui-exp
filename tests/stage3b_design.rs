//! Stage 3B design-system, semantic accessibility, visual hierarchy and
//! clipping/alignment red contract tests.
//!
//! These tests drive the real binary headlessly against `/deccy-new` and small
//! generated git fixtures. They encode the Stage 3B migration targets:
//!
//! 1. views no longer call the removed legacy widget helpers and use theme
//!    tokens (no raw `raised` fill / hardcoded hex colours);
//! 2. toolbar, drawer, inspector, menu, settings, agent, conflict and text
//!    viewer controls expose semantic roles, focusability and labels;
//! 3. inspector/dialog typography and control geometry follow the design
//!    scale, with active/primary controls visually distinct from quiet ones;
//! 4. status bar, drawer header and menus are quiet, contained and aligned,
//!    with no pill containers anywhere.

mod common;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use common::{
    gui_tree, write_deccy_store, write_script, DecisionSpec, TempDir, TreeElement, TreeSnapshot,
};
use serde_json::{json, Value};

const STORE: &str = "/deccy-new";
const VIEWPORT: &str = "1440x900";
const SIZES: &[&str] = &["1440x900", "1100x720", "900x600"];
const SCENES: &[&str] = &[
    "drawer",
    "history",
    "compare",
    "accumulated-diff",
    "conflict",
    "settings",
    "actions",
    "filters",
    "agent",
    "selection",
    "context",
    "hover",
];
const WAIT_S: f64 = 4.0;
const NODE_ID: &str = "zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz";

// ---------------------------------------------------------------------------
// Tree helpers
// ---------------------------------------------------------------------------

fn parse(tree: &str) -> TreeSnapshot {
    TreeSnapshot::parse(tree)
}

fn baseline(scratch: &TempDir, name: &str, size: &str) -> TreeSnapshot {
    parse(&gui_tree(scratch, &format!("{name}.json"), Path::new(STORE), size, &[]))
}

fn scene(scratch: &TempDir, name: &str, scene_name: &str, size: &str) -> TreeSnapshot {
    parse(&gui_tree(
        scratch,
        &format!("{name}.json"),
        Path::new(STORE),
        size,
        &["--scene", scene_name],
    ))
}

fn scripted_scene(
    scratch: &TempDir,
    store: &Path,
    name: &str,
    scene_name: &str,
    events: Vec<Value>,
    size: &str,
) -> TreeSnapshot {
    let script = write_script(
        scratch,
        &format!("{name}.script.json"),
        &Value::Array(events).to_string(),
    );
    parse(&gui_tree(
        scratch,
        &format!("{name}.tree.json"),
        store,
        size,
        &[
            "--scene",
            scene_name,
            "--script",
            script.to_str().expect("utf-8 script path"),
        ],
    ))
}

fn descendants<'a>(snap: &'a TreeSnapshot, scope_key: &str) -> Vec<&'a TreeElement> {
    let Some(scope) = snap.element_by_key(scope_key) else {
        return Vec::new();
    };
    let prefix = format!("{}/", scope.path);
    snap.elements
        .iter()
        .filter(|element| element.path.starts_with(&prefix))
        .collect()
}

fn text_descendants<'a>(snap: &'a TreeSnapshot, scope_key: &str) -> Vec<&'a TreeElement> {
    descendants(snap, scope_key)
        .into_iter()
        .filter(|element| element.role == "text" || element.role == "heading")
        .collect()
}

fn center_y(rect: &common::Rect) -> f32 {
    rect.y + rect.h * 0.5
}

fn fill_of(element: &TreeElement) -> Option<String> {
    element.fill.as_deref().map(|fill| fill.to_ascii_lowercase())
}

fn is_legacy_raised(element: &TreeElement) -> bool {
    fill_of(element).is_some_and(|fill| fill == "#27272aff")
}

fn is_transparent(element: &TreeElement) -> bool {
    fill_of(element).is_some_and(|fill| fill == "#00000000")
}

// ---------------------------------------------------------------------------
// Source-level migration contract
// ---------------------------------------------------------------------------

fn strip_line_comments(source: &str) -> String {
    let mut out = String::with_capacity(source.len());
    for line in source.lines() {
        out.push_str(line.split("//").next().unwrap_or(""));
        out.push('\n');
    }
    out
}

fn contains_call(source: &str, name: &str) -> bool {
    let cleaned = strip_line_comments(source);
    let mut search = 0usize;
    while let Some(relative) = cleaned[search..].find(name) {
        let index = search + relative;
        let before = cleaned[..index].chars().next_back();
        let boundary_before = before.is_none_or(|c| !(c.is_alphanumeric() || c == '_'));
        if boundary_before {
            let rest = cleaned[index + name.len()..].trim_start();
            if rest.starts_with('(') {
                return true;
            }
        }
        search = index + name.len();
    }
    false
}

fn defines_function(source: &str, name: &str) -> bool {
    let cleaned = strip_line_comments(source);
    let mut search = 0usize;
    while let Some(relative) = cleaned[search..].find("fn") {
        let index = search + relative;
        let before = cleaned[..index].chars().next_back();
        let boundary_before = before.is_none_or(|c| !(c.is_alphanumeric() || c == '_'));
        if boundary_before {
            let rest = cleaned[index + 2..].trim_start();
            if let Some(after) = rest.strip_prefix(name) {
                let boundary_after = after
                    .chars()
                    .next()
                    .is_none_or(|c| !(c.is_alphanumeric() || c == '_'));
                if boundary_after {
                    return true;
                }
            }
        }
        search = index + 2;
    }
    false
}

fn production_views() -> Vec<(String, String)> {
    let ui = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/ui");
    let mut files = Vec::new();
    for entry in fs::read_dir(&ui).unwrap_or_else(|error| panic!("read {}: {error}", ui.display())) {
        let path = entry.expect("directory entry").path();
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        if !name.ends_with(".rs")
            || matches!(name, "widgets.rs" | "theme.rs" | "stage3a_tests.rs")
        {
            continue;
        }
        let source = fs::read_to_string(&path)
            .unwrap_or_else(|error| panic!("read {}: {error}", path.display()));
        files.push((name.to_string(), source));
    }
    files.sort_by(|a, b| a.0.cmp(&b.0));
    files
}

#[test]
fn production_views_use_semantic_widgets_and_theme_tokens_only() {
    let widgets = fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("src/ui/widgets.rs"),
    )
    .expect("read widgets.rs");

    let files = production_views();
    assert!(
        files.len() >= 10,
        "expected the production view modules, found {:?}",
        files.iter().map(|(name, _)| name).collect::<Vec<_>>()
    );

    let mut failures = Vec::new();
    for legacy in ["toolbar_button", "icon_button", "menu_row", "check_row", "heading"] {
        if defines_function(&widgets, legacy) {
            failures.push(format!(
                "src/ui/widgets.rs still defines the legacy helper fn {legacy}"
            ));
        }
    }
    let mut combined = String::new();
    for (name, source) in &files {
        combined.push_str(source);
        combined.push('\n');
        let cleaned = strip_line_comments(source);
        for (line_index, line) in source.lines().enumerate() {
            let code = line.split("//").next().unwrap_or("");
            for legacy in ["toolbar_button", "icon_button", "menu_row", "check_row", "heading"] {
                if contains_call(code, legacy) {
                    failures.push(format!(
                        "src/ui/{name}:{} still calls removed legacy widgets::{legacy}(...): {}",
                        line_index + 1,
                        line.trim()
                    ));
                }
            }
            if code.contains("hex(") || code.contains("rune::hex(") {
                failures.push(format!(
                    "src/ui/{name}:{} hardcodes a colour via hex(...) instead of a Theme token: {}",
                    line_index + 1,
                    line.trim()
                ));
            }
            if code.contains("t.raised") || code.contains("theme.raised") {
                failures.push(format!(
                    "src/ui/{name}:{} uses the flat compat `raised` fill instead of surface/accent tokens: {}",
                    line_index + 1,
                    line.trim()
                ));
            }
            let lowercase = code.to_ascii_lowercase();
            if lowercase.contains("#27272a") {
                failures.push(format!(
                    "src/ui/{name}:{} still contains the old hardcoded raised hex #27272a: {}",
                    line_index + 1,
                    line.trim()
                ));
            }
        }
        // Any #rrggbb / #rrggbbaa literal in a view module is a hardcoded colour.
        let bytes = cleaned.as_bytes();
        for index in 0..bytes.len() {
            if bytes[index] != b'#' {
                continue;
            }
            let run = bytes[index + 1..]
                .iter()
                .take_while(|byte| byte.is_ascii_hexdigit())
                .count();
            if run >= 6 {
                let line = cleaned[..index].matches('\n').count() + 1;
                failures.push(format!(
                    "src/ui/{name}:{line} hardcodes a hex colour literal near {:?}",
                    &cleaned[index..(index + 1 + run).min(cleaned.len())]
                ));
            }
        }
        if name != "keys.rs" && !cleaned.contains("Theme") && !cleaned.contains("theme::") {
            failures.push(format!(
                "src/ui/{name} must consume the Theme tokens rather than raw colours"
            ));
        }
    }

    let control_files = [
        "chrome.rs",
        "overlays.rs",
        "drawer.rs",
        "diff_pane.rs",
        "conflict_pane.rs",
        "history_overlay.rs",
        "agent_view.rs",
        "editor_pane.rs",
        "terminal_view.rs",
    ];
    let semantic_names = [
        "button",
        "segmented_control",
        "menu_item",
        "menu_item_with_shortcut",
        "checkbox_row",
        "toggle_row",
        "section_heading",
        "quiet_note",
        "error_note",
        "truncating",
    ];
    for name in control_files {
        let Some((_, source)) = files.iter().find(|(file, _)| file == name) else {
            failures.push(format!("missing production view src/ui/{name}"));
            continue;
        };
        let uses_semantic = semantic_names
            .iter()
            .any(|helper| contains_call(source, helper));
        if !uses_semantic {
            failures.push(format!(
                "src/ui/{name} does not use any widgets:: semantic helper after migration"
            ));
        }
    }
    for helper in ["button", "checkbox_row", "toggle_row", "section_heading"] {
        if !contains_call(&combined, helper) {
            failures.push(format!(
                "production views never call the semantic widgets::{helper} helper"
            ));
        }
    }
    if !contains_call(&combined, "menu_item")
        && !contains_call(&combined, "menu_item_with_shortcut")
    {
        failures.push(
            "production views never call widgets::menu_item / menu_item_with_shortcut".to_string(),
        );
    }

    assert!(
        failures.is_empty(),
        "{} Stage 3B source-migration violation(s):\n  - {}",
        failures.len(),
        failures.join("\n  - ")
    );
}

// ---------------------------------------------------------------------------
// Semantic roles, focusability and labels
// ---------------------------------------------------------------------------

fn check_control(
    snap: &TreeSnapshot,
    key: &str,
    allowed_roles: &[&str],
    require_focus: bool,
    require_label: bool,
    context: &str,
    problems: &mut Vec<String>,
) {
    let Some(element) = snap.element_by_key(key) else {
        problems.push(format!("{context}: missing keyed control {key:?}"));
        return;
    };
    if !allowed_roles.contains(&element.role.as_str()) {
        problems.push(format!(
            "{context}: {key:?} has role {:?}, expected one of {allowed_roles:?}",
            element.role
        ));
    }
    if require_focus && !element.focusable {
        problems.push(format!(
            "{context}: {key:?} (role {:?}) must be focusable",
            element.role
        ));
    }
    if require_label && element.label.as_deref().is_none_or(|label| label.trim().is_empty()) {
        problems.push(format!(
            "{context}: {key:?} (role {:?}) must expose a non-empty accessible label",
            element.role
        ));
    }
}

fn check_control_element(
    element: &TreeElement,
    allowed_roles: &[&str],
    require_focus: bool,
    require_label: bool,
    context: &str,
    problems: &mut Vec<String>,
) {
    let name = element
        .key
        .clone()
        .unwrap_or_else(|| format!("{} ({:?})", element.path, element.label));
    if !allowed_roles.contains(&element.role.as_str()) {
        problems.push(format!(
            "{context}: {name} has role {:?}, expected one of {allowed_roles:?}",
            element.role
        ));
    }
    if require_focus && !element.focusable {
        problems.push(format!(
            "{context}: {name} (role {:?}) must be focusable",
            element.role
        ));
    }
    if require_label && element.label.as_deref().is_none_or(|label| label.trim().is_empty()) {
        problems.push(format!(
            "{context}: {name} (role {:?}) must expose a non-empty accessible label",
            element.role
        ));
    }
}

fn find_control_with_text<'a>(
    snap: &'a TreeSnapshot,
    scope_key: &str,
    label: &str,
) -> Result<&'a TreeElement, String> {
    let scope = snap
        .element_by_key(scope_key)
        .ok_or_else(|| format!("missing scope key {scope_key:?}"))?;
    let prefix = format!("{}/", scope.path);
    let text_element = snap
        .elements
        .iter()
        .find(|element| {
            element.path.starts_with(&prefix)
                && element.role == "text"
                && element
                    .text
                    .as_deref()
                    .is_some_and(|text| text.trim() == label)
        })
        .ok_or_else(|| format!("no text {label:?} found under {scope_key:?}"))?;
    let mut current = text_element.path.clone();
    loop {
        if current == scope.path {
            break;
        }
        let element = snap
            .element_by_path(&current)
            .ok_or_else(|| format!("missing element at {current}"))?;
        if matches!(
            element.role.as_str(),
            "button" | "menuitem" | "tab" | "checkbox" | "switch"
        ) {
            return Ok(element);
        }
        let Some(parent) = element.parent_path() else {
            break;
        };
        current = parent.to_string();
    }
    Err(format!(
        "no semantic control ancestor for text {label:?} under {scope_key:?}"
    ))
}

#[test]
fn toolbar_drawer_and_inspector_controls_expose_semantic_roles_focus_and_labels() {
    let scratch = TempDir::new("stage3b-toolbar-roles");
    let snap = baseline(&scratch, "baseline", VIEWPORT);
    let mut problems = Vec::new();

    check_control(&snap, "search", &["textbox"], true, true, "baseline", &mut problems);
    for key in [
        "history-button",
        "diff-button",
        "actions-button",
        "filters-button",
        "settings-button",
        "reload-button",
        "drawer-toggle",
    ] {
        check_control(&snap, key, &["button"], true, true, "baseline", &mut problems);
    }
    for key in [
        "drawer-tab-Terminal",
        "drawer-tab-Outputs",
        "drawer-tab-Agent",
    ] {
        check_control(
            &snap,
            key,
            &["tab", "button"],
            true,
            true,
            "baseline drawer tabs",
            &mut problems,
        );
    }
    for key in ["inspector-tab-details", "inspector-tab-rationale"] {
        check_control(
            &snap,
            key,
            &["tab", "button"],
            true,
            true,
            "baseline inspector tabs",
            &mut problems,
        );
    }
    check_control(
        &snap,
        "history-close",
        &["button"],
        true,
        true,
        "baseline history overlay",
        &mut problems,
    );

    // Explicitly reject legacy raw group-role controls for the checked keys.
    for key in [
        "history-button",
        "diff-button",
        "actions-button",
        "filters-button",
        "settings-button",
        "reload-button",
        "drawer-toggle",
        "history-close",
        "inspector-tab-details",
        "drawer-tab-Outputs",
    ] {
        if let Some(element) = snap.element_by_key(key) {
            if element.role == "group" {
                problems.push(format!(
                    "baseline: {key:?} still exposes the legacy raw group role"
                ));
            }
        }
    }

    assert!(
        problems.is_empty(),
        "{} semantic role/focus/label problem(s):\n  - {}",
        problems.len(),
        problems.join("\n  - ")
    );
}

fn git_in(root: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(root)
        .args(args)
        .output()
        .unwrap_or_else(|error| panic!("run git {args:?}: {error}"));
    assert!(
        out.status.success(),
        "git {args:?} failed in {}:\nstdout: {}\nstderr: {}",
        root.display(),
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn git_output(root: &Path, args: &[&str]) -> Output {
    Command::new("git")
        .current_dir(root)
        .args(args)
        .output()
        .unwrap_or_else(|error| panic!("run git {args:?}: {error}"))
}

fn init_git(root: &Path) {
    git_in(root, &["init", "-q", "-b", "main"]);
    git_in(root, &["config", "user.name", "stage3b fixture"]);
    git_in(root, &["config", "user.email", "stage3b@example.com"]);
    git_in(root, &["config", "commit.gpgsign", "false"]);
}

fn conflict_store(label: &str) -> (TempDir, PathBuf) {
    let temp = TempDir::new(label);
    let root = temp.path().to_path_buf();
    write_deccy_store(
        &root,
        &[DecisionSpec {
            id: NODE_ID.to_string(),
            kind_type: "text".to_string(),
            title: "stage3b conflict fixture".to_string(),
            rationale: "// conflict decision\n".to_string(),
            claim_path: "f.txt".to_string(),
            claim_content: "base\n".to_string(),
        }],
        &[],
    );
    init_git(&root);
    git_in(&root, &["add", "-A"]);
    git_in(&root, &["commit", "-qm", "base"]);

    git_in(&root, &["checkout", "-q", "-b", "side"]);
    fs::write(root.join("f.txt"), b"theirs\n").expect("write side");
    git_in(&root, &["add", "-A"]);
    git_in(&root, &["commit", "-qm", "side change"]);

    git_in(&root, &["checkout", "-q", "main"]);
    fs::write(root.join("f.txt"), b"ours\n").expect("write main");
    git_in(&root, &["add", "-A"]);
    git_in(&root, &["commit", "-qm", "main change"]);

    let merge = git_output(&root, &["merge", "side"]);
    assert!(
        !merge.status.success(),
        "fixture merge must conflict:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&merge.stdout),
        String::from_utf8_lossy(&merge.stderr)
    );
    (temp, root)
}

fn long_line_store(label: &str) -> (TempDir, PathBuf) {
    let temp = TempDir::new(label);
    let root = temp.path().to_path_buf();
    write_deccy_store(
        &root,
        &[DecisionSpec {
            id: NODE_ID.to_string(),
            kind_type: "text".to_string(),
            title: "stage3b text viewer fixture".to_string(),
            rationale: "short rationale\n".to_string(),
            claim_path: "f.txt".to_string(),
            claim_content: "base\n".to_string(),
        }],
        &[],
    );
    init_git(&root);
    git_in(&root, &["add", "-A"]);
    git_in(&root, &["commit", "-qm", "base"]);
    fs::write(
        root.join(format!(".deccy/rationale/{NODE_ID}.md")),
        format!(
            "LONG_LINE_START {} LONG_LINE_END\n",
            "abcdefghijklmnopqrstuvwxyz0123456789".repeat(120)
        ),
    )
    .expect("write long rationale");
    git_in(&root, &["add", "-A"]);
    git_in(&root, &["commit", "-qm", "long rationale line"]);
    (temp, root)
}

#[test]
fn menus_settings_and_agent_controls_expose_semantic_roles_focus_and_labels() {
    let scratch = TempDir::new("stage3b-menu-roles");
    let mut problems = Vec::new();

    // Actions menu rows.
    let actions = scene(&scratch, "actions", "actions", VIEWPORT);
    let action_keys: Vec<String> = actions
        .elements
        .iter()
        .filter_map(|element| element.key.clone())
        .filter(|key| key.starts_with("action-"))
        .collect();
    if action_keys.len() < 2 {
        problems.push(format!(
            "actions scene: expected action-* menu rows, found {action_keys:?}"
        ));
    }
    for key in &action_keys {
        check_control(
            &actions,
            key,
            &["menuitem"],
            true,
            true,
            "actions menu",
            &mut problems,
        );
    }

    // Filters menu rows.
    let filters = scene(&scratch, "filters", "filters", VIEWPORT);
    for key in ["filter-stale", "filter-drift", "filter-problems"] {
        check_control(
            &filters,
            key,
            &["checkbox"],
            true,
            true,
            "filters menu",
            &mut problems,
        );
    }
    check_control(
        &filters,
        "filter-clear",
        &["menuitem"],
        true,
        true,
        "filters menu",
        &mut problems,
    );

    // Context menu rows.
    let context = scene(&scratch, "context", "context", VIEWPORT);
    let menu_keys: Vec<String> = context
        .elements
        .iter()
        .filter_map(|element| element.key.clone())
        .filter(|key| key.starts_with("card-menu-"))
        .collect();
    if menu_keys.len() < 3 {
        problems.push(format!(
            "context scene: expected card-menu-* rows, found {menu_keys:?}"
        ));
    }
    for key in &menu_keys {
        check_control(
            &context,
            key,
            &["menuitem"],
            false,
            true,
            "context menu",
            &mut problems,
        );
    }
    for key in ["card-menu-open-claims", "card-menu-expand", "card-menu-validate"] {
        check_control(
            &context,
            key,
            &["menuitem"],
            true,
            true,
            "context menu (enabled row)",
            &mut problems,
        );
    }

    // Settings modal toggles/buttons and unkeyed close button.
    let settings = scene(&scratch, "settings", "settings", VIEWPORT);
    for key in ["settings-hide-connectors", "settings-group-by-type"] {
        check_control(
            &settings,
            key,
            &["switch", "checkbox"],
            true,
            true,
            "settings toggles",
            &mut problems,
        );
    }
    for key in ["open-settings-json", "settings-group-lanes", "settings-group-clusters"] {
        check_control(
            &settings,
            key,
            &["button", "tab"],
            true,
            true,
            "settings buttons",
            &mut problems,
        );
    }
    match find_control_with_text(&settings, "settings-dialog", "close") {
        Ok(control) => check_control_element(
            control,
            &["button"],
            true,
            true,
            "settings close",
            &mut problems,
        ),
        Err(error) => problems.push(format!("settings dialog: {error}")),
    }

    // Agent composer note and cancel/run buttons.
    let agent = scene(&scratch, "agent", "agent", VIEWPORT);
    check_control(
        &agent,
        "agent-note",
        &["textbox"],
        true,
        true,
        "agent composer",
        &mut problems,
    );
    for label in ["cancel", "run agent"] {
        match find_control_with_text(&agent, "agent-dialog", label) {
            Ok(control) => check_control_element(
                control,
                &["button"],
                true,
                true,
                &format!("agent composer {label:?}"),
                &mut problems,
            ),
            Err(error) => problems.push(format!("agent dialog: {error}")),
        }
    }

    assert!(
        problems.is_empty(),
        "{} overlay/menu/agent role/focus/label problem(s):\n  - {}",
        problems.len(),
        problems.join("\n  - ")
    );
}

#[test]
fn conflict_and_text_viewer_controls_expose_semantic_roles_focus_and_labels() {
    let scratch = TempDir::new("stage3b-conflict-text-roles");
    let mut problems = Vec::new();

    // Conflict workspace fixture: open conflict mode via the scene, wait for
    // the list and document controls to mount, then inspect the tree.
    let (_conflict_temp, conflict_root) = conflict_store("stage3b-conflict-roles");
    let conflict_script = write_script(
        &scratch,
        "conflict-roles.script.json",
        &json!([
            {"t": 0.1, "type": "move", "key": "conflict-mode", "wait_s": WAIT_S},
            {"t": 0.2, "type": "move", "key": "conflict-row-f.txt", "wait_s": WAIT_S},
            {"t": 0.3, "type": "tap", "key": "conflict-row-f.txt", "wait_s": WAIT_S},
            {"t": 0.4, "type": "move", "key": "conflict-mark-resolved", "wait_s": WAIT_S},
            {"t": 0.5, "type": "move", "key": "conflict-apply-regions", "wait_s": WAIT_S},
            {"t": 2.0, "type": "mark", "name": "end"}
        ])
        .to_string(),
    );
    let conflict = parse(&gui_tree(
        &scratch,
        "conflict-roles.tree.json",
        &conflict_root,
        VIEWPORT,
        &[
            "--scene",
            "conflict",
            "--script",
            conflict_script.to_str().expect("utf-8 script path"),
        ],
    ));
    for key in [
        "conflict-refresh",
        "conflict-close",
        "conflict-open-editor",
        "conflict-mark-resolved",
        "conflict-workspace-close",
        "conflict-take-side-0",
    ] {
        check_control(
            &conflict,
            key,
            &["button"],
            true,
            true,
            "conflict workspace",
            &mut problems,
        );
    }
    // Apply-regions may legitimately be disabled until every region has a
    // choice, so require the semantic role/label but not focusability here.
    check_control(
        &conflict,
        "conflict-apply-regions",
        &["button"],
        false,
        true,
        "conflict workspace apply",
        &mut problems,
    );

    // Text-diff viewer fixture (long rationale line opened from Compare).
    let (_long_temp, long_root) = long_line_store("stage3b-text-viewer-roles");
    let viewer = scripted_scene(
        &scratch,
        &long_root,
        "text-viewer-roles",
        "compare",
        vec![
            json!({"t": 0.1, "type": "move", "key": "diff-mode", "wait_s": WAIT_S}),
            json!({"t": 0.2, "type": "tap", "key": format!("diff-mark-changed-{NODE_ID}"), "wait_s": WAIT_S}),
            json!({"t": 0.3, "type": "tap", "key": format!("diff-fact-rationale-{NODE_ID}"), "wait_s": WAIT_S}),
            json!({"t": 0.4, "type": "move", "key": "diff-text-pane", "wait_s": 1.0}),
        ],
        VIEWPORT,
    );
    for key in ["diff-text-wrap", "diff-text-close", "diff-refresh", "diff-close", "diff-swap"] {
        check_control(
            &viewer,
            key,
            &["button"],
            true,
            true,
            "compare/text viewer",
            &mut problems,
        );
    }
    for key in ["diff-side-from", "diff-side-to"] {
        check_control(
            &viewer,
            key,
            &["button", "tab"],
            true,
            true,
            "compare side selector",
            &mut problems,
        );
    }

    assert!(
        problems.is_empty(),
        "{} conflict/text-viewer role/focus/label problem(s):\n  - {}",
        problems.len(),
        problems.join("\n  - ")
    );
}

// ---------------------------------------------------------------------------
// Visual hierarchy, tokens and control treatment
// ---------------------------------------------------------------------------

#[test]
fn inspector_typography_uses_title_hierarchy_and_section_headings() {
    let scratch = TempDir::new("stage3b-inspector-type");
    let mut problems = Vec::new();
    let selection = scene(&scratch, "selection-type", "selection", VIEWPORT);

    let texts = text_descendants(&selection, "inspector-details");
    let sized: Vec<&TreeElement> = texts
        .iter()
        .copied()
        .filter(|element| element.text_size.is_some() && element.text.is_some())
        .collect();
    if sized.len() < 3 {
        problems.push(format!(
            "inspector-details: expected several styled text rows, found {}",
            sized.len()
        ));
    }
    if let Some(title) = sized
        .iter()
        .copied()
        .max_by(|left, right| {
            left.text_size
                .unwrap_or(0.0)
                .partial_cmp(&right.text_size.unwrap_or(0.0))
                .unwrap_or(std::cmp::Ordering::Equal)
        })
    {
        let title_size = title.text_size.unwrap_or(0.0);
        let title_weight = title.text_weight.unwrap_or(0.0);
        if title_size < 15.0 {
            problems.push(format!(
                "inspector title {:?} uses size {}; expected the title type token (>= 15, theme text_title = 16)",
                title.text, title_size
            ));
        }
        if title_weight < 600.0 {
            problems.push(format!(
                "inspector title {:?} weight {} must be at least 600",
                title.text, title_weight
            ));
        }
        let largest_other = sized
            .iter()
            .copied()
            .filter(|element| element.path != title.path)
            .filter_map(|element| element.text_size)
            .fold(0.0_f32, f32::max);
        if largest_other > title_size - 2.0 {
            problems.push(format!(
                "inspector title size {} must exceed secondary/caption text size {} by at least 2pt (title {:?})",
                title_size, largest_other, title.text
            ));
        }
        if let Some(digest) = selection.element_by_key("inspector-digest") {
            if digest.text_size.is_some_and(|size| size >= title_size) {
                problems.push(format!(
                    "inspector digest caption size {:?} must be smaller than title size {}",
                    digest.text_size, title_size
                ));
            }
        }
    } else {
        problems.push("inspector-details: no title text found".to_string());
    }

    let headings: Vec<&TreeElement> = texts
        .iter()
        .copied()
        .filter(|element| {
            element.role == "heading"
                && element.text.as_deref().is_some_and(|text| !text.trim().is_empty())
        })
        .collect();
    if headings.is_empty() {
        problems.push(
            "inspector-details: section labels must use section_heading (role heading), none found"
                .to_string(),
        );
    }
    for heading in headings {
        if heading.text_weight.unwrap_or(0.0) < 600.0 {
            problems.push(format!(
                "inspector section heading {:?} weight {:?} must be >= 600",
                heading.text, heading.text_weight
            ));
        }
    }

    // Dialog section headings should expose the heading role too.
    let settings = scene(&scratch, "settings-type", "settings", VIEWPORT);
    let settings_headings: Vec<&TreeElement> =
        text_descendants(&settings, "settings-dialog")
            .into_iter()
            .filter(|element| {
                element.role == "heading"
                    && element.text.as_deref().is_some_and(|text| !text.trim().is_empty())
            })
            .collect();
    if settings_headings.is_empty() {
        problems.push(
            "settings-dialog: expected semantic heading labels (section_heading), none found"
                .to_string(),
        );
    }
    let agent = scene(&scratch, "agent-type", "agent", VIEWPORT);
    let agent_headings: Vec<&TreeElement> = text_descendants(&agent, "agent-dialog")
        .into_iter()
        .filter(|element| {
            element.role == "heading"
                && element.text.as_deref().is_some_and(|text| !text.trim().is_empty())
        })
        .collect();
    if agent_headings.is_empty() {
        problems.push(
            "agent-dialog: expected semantic heading labels (section_heading), none found".to_string(),
        );
    }

    assert!(
        problems.is_empty(),
        "{} typography/hierarchy problem(s):\n  - {}",
        problems.len(),
        problems.join("\n  - ")
    );
}

#[test]
fn controls_use_compact_geometry_and_drawer_tabs_align_in_header() {
    let scratch = TempDir::new("stage3b-geometry");
    let mut problems = Vec::new();

    let selection = scene(&scratch, "geometry-selection", "selection", VIEWPORT);
    check_control(
        &selection,
        "copy-id",
        &["button"],
        true,
        true,
        "inspector controls",
        &mut problems,
    );
    if let Some(copy) = selection.element_by_key("copy-id") {
        if !(20.0..=32.0).contains(&copy.rect.h) {
            problems.push(format!(
                "inspector copy-id height {} must be compact (20..32): {:?}",
                copy.rect.h, copy.rect
            ));
        }
        if !(3.0..=8.0).contains(&copy.radius) {
            problems.push(format!(
                "inspector copy-id radius {} must match the compact radius token (3..8)",
                copy.radius
            ));
        }
    }
    for element in &selection.elements {
        let Some(key) = element.key.as_deref() else {
            continue;
        };
        if !key.starts_with("claim-") {
            continue;
        }
        if element.rect.h < 18.0 || element.rect.h > 30.0 {
            problems.push(format!(
                "inspector claim row {key:?} height {} must be compact: {:?}",
                element.rect.h, element.rect
            ));
        }
        if element.radius > 8.0 {
            problems.push(format!(
                "inspector claim row {key:?} radius {} exceeds compact radius token",
                element.radius
            ));
        }
        let prefix = format!("{}/", element.path);
        for child in &selection.elements {
            if child.path.starts_with(&prefix) && child.role == "text" {
                if child.text.as_deref().is_none_or(|text| text.trim().is_empty()) {
                    continue;
                }
                let delta = (center_y(&child.rect) - center_y(&element.rect)).abs();
                if delta > 5.0 {
                    problems.push(format!(
                        "inspector claim row {key:?}: text {:?} center y differs from row center by {:.1}px",
                        child.text, delta
                    ));
                }
                if child.rect.w <= 0.5 || child.rect.h <= 0.5 {
                    problems.push(format!(
                        "inspector claim row {key:?}: text {:?} collapsed to {:?}",
                        child.text, child.rect
                    ));
                }
            }
        }
    }

    // Drawer header tabs: centered, consistent compact tab geometry.
    let drawer = scene(&scratch, "geometry-drawer", "drawer", VIEWPORT);
    let tabs = ["drawer-tab-Terminal", "drawer-tab-Outputs", "drawer-tab-Agent"];
    let mut header_rect = None;
    for key in tabs {
        if let Some(tab) = drawer.element_by_key(key) {
            if let Some(parent) = drawer.parent_of(tab) {
                header_rect = Some(parent.rect);
            }
        }
    }
    if let Some(header) = header_rect {
        if !(24.0..=36.0).contains(&header.h) {
            problems.push(format!(
                "drawer header height {} must stay near the 30px header token: {:?}",
                header.h, header
            ));
        }
        let header_center = center_y(&header);
        for key in tabs {
            let Some(tab) = drawer.element_by_key(key) else {
                problems.push(format!("drawer: missing {key:?}"));
                continue;
            };
            if !(20.0..=32.0).contains(&tab.rect.h) {
                problems.push(format!(
                    "drawer tab {key:?} height {} must be compact (20..32): {:?}",
                    tab.rect.h, tab.rect
                ));
            }
            if !(3.0..=8.0).contains(&tab.radius) {
                problems.push(format!(
                    "drawer tab {key:?} radius {} must use the tab radius token (3..8)",
                    tab.radius
                ));
            }
            if (center_y(&tab.rect) - header_center).abs() > 2.5 {
                problems.push(format!(
                    "drawer tab {key:?} center y {} is not centered in header center y {}",
                    center_y(&tab.rect),
                    header_center
                ));
            }
            if !header.contains(&tab.rect, 0.5) {
                problems.push(format!(
                    "drawer tab {key:?} {:?} must stay inside drawer header {:?}",
                    tab.rect, header
                ));
            }
        }
    } else {
        problems.push("drawer: no drawer tab header found".to_string());
    }

    assert!(
        problems.is_empty(),
        "{} control geometry/alignment problem(s):\n  - {}",
        problems.len(),
        problems.join("\n  - ")
    );
}

#[test]
fn active_and_primary_controls_are_visually_distinguished_from_quiet_controls() {
    let scratch = TempDir::new("stage3b-variants");
    let mut problems = Vec::new();

    let history = baseline(&scratch, "variants-history", VIEWPORT);
    let history_button = history.element_by_key("history-button");
    let diff_button = history.element_by_key("diff-button");
    match (history_button, diff_button) {
        (Some(history_button), Some(diff_button)) => {
            if fill_of(history_button) == fill_of(diff_button) {
                problems.push(format!(
                    "baseline: active history toggle fill {:?} must differ from quiet diff toggle fill {:?}",
                    history_button.fill, diff_button.fill
                ));
            }
        }
        _ => problems.push("baseline: missing history-button or diff-button".to_string()),
    }

    let compare = scene(&scratch, "variants-compare", "compare", VIEWPORT);
    match (
        compare.element_by_key("diff-button"),
        compare.element_by_key("history-button"),
    ) {
        (Some(diff_button), Some(history_button)) => {
            if fill_of(diff_button) == fill_of(history_button) {
                problems.push(format!(
                    "compare: active diff toggle fill {:?} must differ from quiet history toggle fill {:?}",
                    diff_button.fill, history_button.fill
                ));
            }
        }
        _ => problems.push("compare: missing diff-button or history-button".to_string()),
    }

    let agent = scene(&scratch, "variants-agent", "agent", VIEWPORT);
    let cancel = find_control_with_text(&agent, "agent-dialog", "cancel");
    let run = find_control_with_text(&agent, "agent-dialog", "run agent");
    match (cancel, run) {
        (Ok(cancel), Ok(run)) => {
            if fill_of(cancel) == fill_of(run) {
                problems.push(format!(
                    "agent composer: primary run button fill {:?} must differ from ghost cancel fill {:?}",
                    run.fill, cancel.fill
                ));
            }
            if is_transparent(run) {
                problems.push(
                    "agent composer: primary `run agent` button must not be a transparent ghost control"
                        .to_string(),
                );
            }
        }
        (Err(error), _) | (_, Err(error)) => problems.push(format!("agent composer: {error}")),
    }

    // No semantic control should still paint the old flat solid raised fill.
    let mut checked_controls = 0usize;
    let mut distinct_fills = std::collections::BTreeSet::new();
    for key in [
        "search",
        "history-button",
        "diff-button",
        "actions-button",
        "filters-button",
        "settings-button",
        "reload-button",
        "drawer-toggle",
        "drawer-tab-Terminal",
        "drawer-tab-Outputs",
        "drawer-tab-Agent",
        "inspector-tab-details",
        "inspector-tab-rationale",
        "history-close",
    ] {
        if let Some(element) = history.element_by_key(key) {
            checked_controls += 1;
            if is_legacy_raised(element) {
                problems.push(format!(
                    "baseline: {key:?} still paints the old flat #27272a raised fill"
                ));
            }
            if let Some(fill) = fill_of(element) {
                distinct_fills.insert(fill);
            }
            if !(20.0..=44.0).contains(&element.rect.h) {
                problems.push(format!(
                    "baseline: {key:?} height {} outside compact control range 20..44",
                    element.rect.h
                ));
            }
            if !(3.0..=14.0).contains(&element.radius) {
                problems.push(format!(
                    "baseline: {key:?} radius {} outside token radius range 3..14",
                    element.radius
                ));
            }
        }
    }
    if checked_controls == 0 {
        problems.push("baseline: no semantic controls found".to_string());
    }
    if distinct_fills.len() < 2 {
        problems.push(format!(
            "baseline: controls are all the same flat fill token ({distinct_fills:?}); active/quiet states must be distinguishable"
        ));
    }

    // Compare/text viewer primary/side controls must not use old raised fill.
    for key in [
        "diff-refresh",
        "diff-close",
        "diff-swap",
        "diff-side-from",
        "diff-side-to",
    ] {
        if let Some(element) = compare.element_by_key(key) {
            if is_legacy_raised(element) {
                problems.push(format!(
                    "compare: {key:?} still paints the old flat #27272a raised fill"
                ));
            }
        }
    }
    if let Ok(cancel) = find_control_with_text(&agent, "agent-dialog", "cancel") {
        if is_legacy_raised(cancel) {
            problems.push("agent composer: cancel still paints old #27272a raised fill".to_string());
        }
    }
    if let Ok(run) = find_control_with_text(&agent, "agent-dialog", "run agent") {
        if is_legacy_raised(run) {
            problems.push("agent composer: run agent still paints old #27272a raised fill".to_string());
        }
    }

    assert!(
        problems.is_empty(),
        "{} visual variant problem(s):\n  - {}",
        problems.len(),
        problems.join("\n  - ")
    );
}

#[test]
fn menus_and_dialogs_use_consistent_theme_surface_tokens_and_geometry() {
    let scratch = TempDir::new("stage3b-surfaces");
    let mut problems = Vec::new();
    // New Stage 3A surface tokens (surface, surface_raised, surface_overlay);
    // the old `t.base.card` fill (#1c1d20ff) and compat raised (#27272aff) are
    // deliberately excluded.
    let allowed_surface_fills = ["#202029ff", "#1c1c20ff", "#141417ff"];

    let actions = scene(&scratch, "surfaces-actions", "actions", VIEWPORT);
    let filters = scene(&scratch, "surfaces-filters", "filters", VIEWPORT);
    let context = scene(&scratch, "surfaces-context", "context", VIEWPORT);
    let hover = scene(&scratch, "surfaces-hover", "hover", VIEWPORT);
    let settings = scene(&scratch, "surfaces-settings", "settings", VIEWPORT);

    let menu_checks: Vec<(&str, &TreeSnapshot)> = vec![
        ("actions-menu", &actions),
        ("filters-menu", &filters),
        ("context-menu", &context),
    ];
    let mut menu_fills = std::collections::BTreeSet::new();
    let mut menu_radii = std::collections::BTreeSet::new();
    let mut menu_radii_values = Vec::new();
    for (key, snap) in &menu_checks {
        let Some(menu) = snap.element_by_key(key) else {
            problems.push(format!("missing menu container {key:?}"));
            continue;
        };
        match fill_of(menu) {
            Some(fill) if allowed_surface_fills.contains(&fill.as_str()) => {
                menu_fills.insert(fill);
            }
            other => problems.push(format!(
                "{key:?} fill {:?} must use a Stage 3A surface token ({allowed_surface_fills:?})",
                other
            )),
        }
        if !(4.0..=14.0).contains(&menu.radius) {
            problems.push(format!(
                "{key:?} radius {} must stay within the token radius range 4..14",
                menu.radius
            ));
        }
        menu_radii.insert((menu.radius * 100.0).round() as i32);
        menu_radii_values.push(menu.radius);

        // Interactive rows retain consistent inner padding inside the menu.
        for child in descendants(snap, key) {
            let interactive = matches!(
                child.role.as_str(),
                "button" | "menuitem" | "checkbox" | "switch" | "tab"
            );
            if !interactive {
                continue;
            }
            let left_inset = child.rect.x - menu.rect.x;
            let right_inset = menu.rect.right() - child.rect.right();
            if left_inset < 2.5 || right_inset < 2.5 {
                problems.push(format!(
                    "{key:?}: row {} key={:?} loses horizontal padding (left {:.1}, right {:.1})",
                    child.path, child.key, left_inset, right_inset
                ));
            }
        }
    }
    if menu_fills.len() > 1 {
        problems.push(format!(
            "menu containers do not share one overlay surface token: {menu_fills:?}"
        ));
    }
    if menu_radii.len() > 1 {
        problems.push(format!(
            "menu containers do not share one radius token: {menu_radii_values:?}"
        ));
    }

    for (key, snap) in [
        ("hover-card", &hover),
        ("settings-dialog", &settings),
    ] {
        let Some(panel) = snap.element_by_key(key) else {
            problems.push(format!("missing overlay panel {key:?}"));
            continue;
        };
        match fill_of(panel) {
            Some(fill) if allowed_surface_fills.contains(&fill.as_str()) => {}
            other => problems.push(format!(
                "{key:?} fill {:?} must use a Stage 3A surface token ({allowed_surface_fills:?})",
                other
            )),
        }
        if !(4.0..=20.0).contains(&panel.radius) {
            problems.push(format!(
                "{key:?} radius {} is not a consistent rounded surface token",
                panel.radius
            ));
        }
    }

    assert!(
        problems.is_empty(),
        "{} menu/overlay surface problem(s):\n  - {}",
        problems.len(),
        problems.join("\n  - ")
    );
}

// ---------------------------------------------------------------------------
// Status bar, drawer header and pills
// ---------------------------------------------------------------------------

#[test]
fn status_bar_is_quiet_and_drawer_toggle_fits_its_strip_at_three_viewports() {
    let scratch = TempDir::new("stage3b-status");
    let mut problems = Vec::new();
    for size in SIZES {
        let snap = baseline(&scratch, &format!("status-{size}"), size);
        let Some(toggle) = snap.element_by_key("drawer-toggle") else {
            problems.push(format!("{size}: missing drawer-toggle"));
            continue;
        };
        let Some(header) = snap.parent_of(toggle) else {
            problems.push(format!("{size}: drawer-toggle has no drawer header parent"));
            continue;
        };
        if header.key.as_deref() != Some("drawer-header") {
            problems.push(format!(
                "{size}: drawer-toggle must sit in drawer-header, got {:?}",
                header.key
            ));
        }
        if !(24.0..=36.0).contains(&header.rect.h) {
            problems.push(format!(
                "{size}: drawer header height {} is not compact (24..36): {:?}",
                header.rect.h, header.rect
            ));
        }
        if !header.rect.contains(&toggle.rect, 0.5) {
            problems.push(format!(
                "{size}: drawer-toggle {:?} must sit inside drawer header {:?}",
                toggle.rect, header.rect
            ));
        }
        if toggle.rect.h > header.rect.h + 0.5 {
            problems.push(format!(
                "{size}: drawer-toggle height {} exceeds drawer header height {}",
                toggle.rect.h, header.rect.h
            ));
        }
        let Some(status) = snap.element_by_key("status-bar") else {
            problems.push(format!("{size}: missing status-bar"));
            continue;
        };
        if !(18.0..=34.0).contains(&status.rect.h) {
            problems.push(format!(
                "{size}: status bar height {} is not compact (18..34): {:?}",
                status.rect.h, status.rect
            ));
        }
        if status.rect.bottom() > snap.viewport.1 + 0.5 {
            problems.push(format!(
                "{size}: status bar {:?} overflows viewport height {}",
                status.rect, snap.viewport.1
            ));
        }
        let status_prefix = format!("{}/", status.path);
        for element in &snap.elements {
            if !element.path.starts_with(&status_prefix) || element.role != "text" {
                continue;
            }
            let Some(text) = element.text.as_deref() else {
                continue;
            };
            if text.chars().any(|c| c.is_ascii_digit()) {
                problems.push(format!(
                    "{size}: status bar contains numeric text {text:?}; status counts must stay removed"
                ));
            }
            let lowercase = text.to_lowercase();
            for filler in [
                "nodes",
                "decisions",
                "connectors",
                "edges",
                "cards",
                "visible",
                "stale",
                "drift",
                "problems",
                "selected",
                "loading",
                "computing",
            ] {
                if lowercase.contains(filler) {
                    problems.push(format!(
                        "{size}: status bar contains filler/count text {text:?} (matched {filler:?})"
                    ));
                }
            }
        }
        for key in ["history-strip", "history-strip-label"] {
            if snap.element_by_key(key).is_some() {
                problems.push(format!("{size}: legacy {key:?} is still rendered"));
            }
        }
    }
    assert!(
        problems.is_empty(),
        "{} status-bar problem(s):\n  - {}",
        problems.len(),
        problems.join("\n  - ")
    );
}

#[test]
fn no_pill_containers_in_baseline_or_any_scene() {
    let scratch = TempDir::new("stage3b-pills");
    let mut problems = Vec::new();
    let check = |name: &str, snap: &TreeSnapshot, problems: &mut Vec<String>| {
        for element in &snap.elements {
            if element.radius >= 8.0 && element.rect.h <= 20.0 && element.rect.w > 24.0 {
                problems.push(format!(
                    "{name}: pill container at {} key={:?} role={} rect={:?} radius={}",
                    element.path, element.key, element.role, element.rect, element.radius
                ));
            }
        }
    };
    let base = baseline(&scratch, "pills-base", VIEWPORT);
    check("baseline", &base, &mut problems);
    for scene_name in SCENES {
        let snap = scene(&scratch, &format!("pills-{scene_name}"), scene_name, VIEWPORT);
        check(&format!("scene {scene_name}"), &snap, &mut problems);
    }
    assert!(
        problems.is_empty(),
        "{} pill container(s) found:\n  - {}",
        problems.len(),
        problems.join("\n  - ")
    );
}

/// Judge gap: inspector claim rows are interactive buttons (click opens the
/// editor/diff; secondary click opens a context menu) but are not focusable,
/// have no accessible label, no hover/focus treatment and no pointer cursor.
/// Stage 3B requires interactive controls to expose semantic roles, labels,
/// focusability and hover/focus semantics.
#[test]
fn inspector_claim_rows_expose_button_role_focus_and_label() {
    let scratch = TempDir::new("stage3b-claim-semantics");
    let selection = scene(&scratch, "claim-semantics", "selection", VIEWPORT);
    let mut problems = Vec::new();
    let mut rows = 0usize;
    for element in &selection.elements {
        let Some(key) = element.key.as_deref() else {
            continue;
        };
        if !key.starts_with("claim-") || key == "claim-menu" {
            continue;
        }
        rows += 1;
        if element.role != "button" {
            problems.push(format!(
                "claim row {key:?} has role {:?}, expected button",
                element.role
            ));
        }
        if !element.focusable {
            problems.push(format!(
                "claim row {key:?} must be keyboard focusable"
            ));
        }
        if element.label.as_deref().is_none_or(|label| label.trim().is_empty()) {
            problems.push(format!(
                "claim row {key:?} must expose a non-empty accessible label"
            ));
        }
    }
    if rows == 0 {
        problems.push("selection scene has no claim-* rows to check".to_string());
    }
    assert!(
        problems.is_empty(),
        "{} inspector claim-row semantic problem(s):\n  - {}",
        problems.len(),
        problems.join("\n  - ")
    );
}

// ---------------------------------------------------------------------------
// Judge additions (pass 2): compare noise, row focus stops, selected state
// and right-rail-max workspace containment
// ---------------------------------------------------------------------------

/// Compare's changelist already owns the `+ added / − removed / ~ changed`
/// counts; the canvas legend must not repeat the same count strings, and the
/// empty inspector selection note must appear only once. The required keys
/// (`diff-counts`, `diff-legend`, `diff-changelist`, `diff-changes`) stay.
#[test]
fn compare_keeps_required_keys_without_duplicate_counts_or_empty_selection_note() {
    let scratch = TempDir::new("stage3b-compare-noise");
    let compare = scene(&scratch, "compare-noise", "compare", VIEWPORT);
    let mut problems = Vec::new();
    for key in [
        "diff-mode",
        "diff-history",
        "diff-changelist",
        "diff-counts",
        "diff-legend",
        "diff-changes",
    ] {
        if compare.element_by_key(key).is_none() {
            problems.push(format!("compare scene must keep required key {key:?}"));
        }
    }
    let mut counts: std::collections::BTreeMap<String, usize> = Default::default();
    let mut empty_selection_notes = 0usize;
    for element in &compare.elements {
        if element.role != "text" {
            continue;
        }
        let Some(text) = element.text.as_deref() else {
            continue;
        };
        let trimmed = text.trim();
        if trimmed == "no node selected" {
            empty_selection_notes += 1;
        }
        let starts_with_mark =
            trimmed.starts_with('+') || trimmed.starts_with('~') || trimmed.starts_with('−');
        let ends_with_kind = trimmed.ends_with("added")
            || trimmed.ends_with("removed")
            || trimmed.ends_with("changed");
        if starts_with_mark && ends_with_kind {
            *counts.entry(trimmed.to_string()).or_default() += 1;
        }
    }
    if empty_selection_notes != 1 {
        problems.push(format!(
            "compare scene must render the empty-selection note exactly once, found \
             {empty_selection_notes}"
        ));
    }
    if counts.is_empty() {
        problems.push("compare scene rendered no count labels at all".to_string());
    }
    for (label, seen) in counts {
        if seen > 1 {
            problems.push(format!(
                "compare scene repeats the count label {label:?} {seen} times (changelist and \
                 canvas legend must not duplicate counts)"
            ));
        }
    }
    assert!(
        problems.is_empty(),
        "{} compare noise/duplication problem(s):\n  - {}",
        problems.len(),
        problems.join("\n  - ")
    );
}

/// Compare history rows currently wrap the shared `vcs-row-*`/`vcs-worktree-row`
/// button inside a second focusable `role=button` `diff-history-row-*` wrapper
/// with the identical rect. That gives every row two focus stops (the outer
/// wrapper has no press handler of its own). Each row must expose one
/// interactive, focusable button control.
#[test]
fn compare_history_rows_expose_one_focusable_button_per_row() {
    let scratch = TempDir::new("stage3b-compare-row-semantics");
    let compare = scene(&scratch, "compare-row-semantics", "compare", VIEWPORT);
    let mut problems = Vec::new();
    let buttons: Vec<&TreeElement> = compare
        .elements
        .iter()
        .filter(|element| element.role == "button" && element.focusable)
        .collect();
    for (index, left) in buttons.iter().enumerate() {
        for right in buttons.iter().skip(index + 1) {
            let same_rect = (left.rect.x - right.rect.x).abs() < 0.5
                && (left.rect.y - right.rect.y).abs() < 0.5
                && (left.rect.w - right.rect.w).abs() < 0.5
                && (left.rect.h - right.rect.h).abs() < 0.5;
            if same_rect {
                problems.push(format!(
                    "compare overlays two focusable button controls on the same rect {:?}: \
                     key={:?} ({:?}) and key={:?} ({:?})",
                    left.rect,
                    left.key,
                    left.label,
                    right.key,
                    right.label
                ));
            }
        }
    }
    let mut rows = 0usize;
    for element in &compare.elements {
        if element
            .key
            .as_deref()
            .is_some_and(|key| key.starts_with("diff-history-row-"))
        {
            rows += 1;
        }
    }
    if rows == 0 {
        problems.push("compare scene has no diff-history-row-* rows".to_string());
    }
    assert!(
        problems.is_empty(),
        "{} compare row focus-stop problem(s):\n  - {}",
        problems.len(),
        problems.join("\n  - ")
    );
}

/// Selecting a conflict row must keep its selected tint after the pointer
/// leaves the row. The current row applies `.fill(selected_tint)` and then
/// immediately overwrites it with a second `.fill(Color::TRANSPARENT)`.
#[test]
fn conflict_selected_row_shows_selected_tint_after_pointer_leaves() {
    let scratch = TempDir::new("stage3b-conflict-selected-row");
    let (_temp, root) = conflict_store("stage3b-conflict-selected-row");
    let base_events = vec![
        json!({"t": 0.1, "type": "move", "key": "conflict-mode", "wait_s": WAIT_S}),
        json!({"t": 0.2, "type": "move", "key": "conflict-row-f.txt", "wait_s": WAIT_S}),
        json!({"t": 0.3, "type": "move", "key": "conflicts-button", "wait_s": 1.0}),
        json!({"t": 1.0, "type": "mark", "name": "end"}),
    ];
    let unselected = scripted_scene(
        &scratch,
        &root,
        "conflict-row-unselected",
        "conflict",
        base_events,
        VIEWPORT,
    );
    let selected = scripted_scene(
        &scratch,
        &root,
        "conflict-row-selected",
        "conflict",
        vec![
            json!({"t": 0.1, "type": "move", "key": "conflict-mode", "wait_s": WAIT_S}),
            json!({"t": 0.2, "type": "move", "key": "conflict-row-f.txt", "wait_s": WAIT_S}),
            json!({"t": 0.3, "type": "tap", "key": "conflict-row-f.txt", "wait_s": 1.0}),
            json!({"t": 0.5, "type": "move", "key": "conflicts-button", "wait_s": 1.0}),
            json!({"t": 2.0, "type": "mark", "name": "end"}),
        ],
        VIEWPORT,
    );
    let mut problems = Vec::new();
    let unselected_row = unselected.element_by_key("conflict-row-f.txt");
    let selected_row = selected.element_by_key("conflict-row-f.txt");
    match (unselected_row, selected_row) {
        (Some(unselected_row), Some(selected_row)) => {
            let unselected_fill = fill_of(unselected_row);
            let selected_fill = fill_of(selected_row);
            if selected_fill.is_none() || is_transparent(selected_row) {
                problems.push(format!(
                    "selected conflict row has no visible selected fill: {:?}",
                    selected_fill
                ));
            }
            if selected_fill == unselected_fill {
                problems.push(format!(
                    "selected conflict row fill {:?} must differ from the unselected row fill \
                     {:?} once the pointer has left the row",
                    selected_fill, unselected_fill
                ));
            }
        }
        (None, _) | (_, None) => {
            problems.push("conflict row f.txt missing before or after selection".to_string());
        }
    }
    assert!(
        problems.is_empty(),
        "{} selected conflict row problem(s):\n  - {}",
        problems.len(),
        problems.join("\n  - ")
    );
}

/// At 900x600 with the right rail dragged to its maximum, the graph canvas is
/// only 275px wide while the centre text viewer still offsets its content by a
/// fixed 300px overlay gutter. The text viewer ends up zero-width/x=300 and
/// its header controls are outside the canvas/window.
#[test]
fn right_rail_max_width_keeps_compare_text_viewer_usable() {
    let scratch = TempDir::new("stage3b-railmax-textviewer");
    let (_temp, root) = long_line_store("stage3b-railmax-textviewer");
    let snap = scripted_scene(
        &scratch,
        &root,
        "railmax-textviewer",
        "compare",
        vec![
            json!({"t": 0.05, "type": "drag", "key": "right-grip", "dx": -400.0, "dy": 0.0, "dur": 0.1}),
            json!({"t": 0.15, "type": "move", "key": "diff-mode", "wait_s": WAIT_S}),
            json!({"t": 0.25, "type": "tap", "key": format!("diff-mark-changed-{NODE_ID}"), "wait_s": WAIT_S}),
            json!({"t": 0.35, "type": "tap", "key": format!("diff-fact-rationale-{NODE_ID}"), "wait_s": WAIT_S}),
            json!({"t": 0.7, "type": "mark", "name": "end"}),
        ],
        "900x600",
    );
    let mut problems = Vec::new();
    let window = common::Rect {
        x: 0.0,
        y: 0.0,
        w: snap.viewport.0,
        h: snap.viewport.1,
    };
    let Some(grip) = snap.element_by_key("right-grip") else {
        problems.push("missing right-grip".to_string());
        assert!(problems.is_empty(), "{}", problems.join("\n  - "));
        return;
    };
    let canvas_right = grip.rect.x;
    let Some(pane) = snap.element_by_key("diff-text-pane") else {
        problems.push("text viewer did not open at rail max width".to_string());
        assert!(problems.is_empty(), "{}", problems.join("\n  - "));
        return;
    };
    if pane.rect.w < 60.0 || pane.rect.h < 100.0 {
        problems.push(format!(
            "diff-text-pane collapsed/unusable at max rail width: {:?} (centre pane ends at x={canvas_right})",
            pane.rect
        ));
    }
    if pane.rect.x < -0.5 || pane.rect.right() > canvas_right + 0.5 {
        problems.push(format!(
            "diff-text-pane {:?} must stay inside the centre pane ending at x={canvas_right} at max rail width",
            pane.rect
        ));
    }
    for key in ["diff-text-wrap", "diff-text-close"] {
        match snap.element_by_key(key) {
            None => problems.push(format!("text viewer is missing {key:?}")),
            Some(control) => {
                if control.rect.w < 8.0 || control.rect.h < 8.0 {
                    problems.push(format!(
                        "text viewer control {key:?} collapsed to {:?} at max rail width",
                        control.rect
                    ));
                }
                if !pane.rect.contains(&control.rect, 1.0) {
                    problems.push(format!(
                        "text viewer control {key:?} {:?} must stay inside diff-text-pane {:?}",
                        control.rect, pane.rect
                    ));
                }
                if !window.contains(&control.rect, 0.5)
                    || control.rect.right() > canvas_right + 0.5
                {
                    problems.push(format!(
                        "text viewer control {key:?} {:?} is clipped by the rail/canvas edge at x={canvas_right}",
                        control.rect
                    ));
                }
            }
        }
    }
    assert!(
        problems.is_empty(),
        "{} max-rail text viewer problem(s):\n  - {}",
        problems.len(),
        problems.join("\n  - ")
    );
}

/// At 900x600 with the right rail at maximum, the centre text viewer is only
/// ~155px wide. Its header must stack rather than leave the document title and
/// sides collapsed to zero/truncated slivers while the buttons keep full width.
#[test]
fn right_rail_max_width_text_viewer_header_keeps_title_and_sides_visible() {
    let scratch = TempDir::new("stage3b-railmax-header");
    let (_temp, root) = long_line_store("stage3b-railmax-header");
    let snap = scripted_scene(
        &scratch,
        &root,
        "railmax-header",
        "compare",
        vec![
            json!({"t": 0.05, "type": "drag", "key": "right-grip", "dx": -400.0, "dy": 0.0, "dur": 0.1}),
            json!({"t": 0.15, "type": "move", "key": "diff-mode", "wait_s": WAIT_S}),
            json!({"t": 0.25, "type": "tap", "key": format!("diff-mark-changed-{NODE_ID}"), "wait_s": WAIT_S}),
            json!({"t": 0.35, "type": "tap", "key": format!("diff-fact-rationale-{NODE_ID}"), "wait_s": WAIT_S}),
            json!({"t": 0.7, "type": "mark", "name": "end"}),
        ],
        "900x600",
    );
    let mut problems = Vec::new();
    let Some(pane) = snap.element_by_key("diff-text-pane") else {
        panic!("diff-text-pane did not open at max rail width");
    };
    let prefix = format!("{}/", pane.path);
    let header_texts: Vec<&TreeElement> = snap
        .elements
        .iter()
        .filter(|element| {
            element.path.starts_with(&prefix)
                && (element.role == "text" || element.role == "heading")
                && element.text.is_some()
        })
        .collect();
    let title = header_texts
        .iter()
        .find(|element| element.text.as_deref() == Some("rationale"));
    match title {
        Some(element) if element.rect.w >= 24.0 => {}
        Some(element) => problems.push(format!(
            "text viewer title collapsed to {:?} at max rail width (header must stack or keep the title readable)",
            element.rect
        )),
        None => problems.push("text viewer title 'rationale' is missing at max rail width".to_string()),
    }
    let sides = header_texts
        .iter()
        .find(|element| element.text.as_deref().is_some_and(|text| text.contains('→')));
    match sides {
        Some(element) if element.rect.w >= 24.0 => {}
        Some(element) => problems.push(format!(
            "text viewer sides label collapsed to {:?} at max rail width (header must stack or keep sides readable)",
            element.rect
        )),
        None => problems.push("text viewer sides label is missing at max rail width".to_string()),
    }
    assert!(
        problems.is_empty(),
        "{} max-rail text viewer header problem(s):\n  - {}",
        problems.len(),
        problems.join("\n  - ")
    );
}

/// Same fixed 300px overlay gutter in conflict mode: at 900x600 with the rail
/// at max width, `conflict-document` collapses to width 0 at x=300 and its
/// workspace buttons overflow past the 275px canvas into the rail/window edge.
#[test]
fn right_rail_max_width_keeps_conflict_workspace_usable() {
    let scratch = TempDir::new("stage3b-railmax-conflict");
    let (_temp, root) = conflict_store("stage3b-railmax-conflict");
    let snap = scripted_scene(
        &scratch,
        &root,
        "railmax-conflict",
        "conflict",
        vec![
            json!({"t": 0.05, "type": "drag", "key": "right-grip", "dx": -400.0, "dy": 0.0, "dur": 0.1}),
            json!({"t": 0.15, "type": "move", "key": "conflict-mode", "wait_s": WAIT_S}),
            json!({"t": 0.25, "type": "tap", "key": "conflict-row-f.txt", "wait_s": WAIT_S}),
            json!({"t": 2.0, "type": "mark", "name": "end"}),
        ],
        "900x600",
    );
    let mut problems = Vec::new();
    let Some(grip) = snap.element_by_key("right-grip") else {
        problems.push("missing right-grip".to_string());
        assert!(problems.is_empty(), "{}", problems.join("\n  - "));
        return;
    };
    let canvas_right = grip.rect.x;
    let Some(workspace) = snap.element_by_key("conflict-document") else {
        problems.push("conflict workspace did not mount at rail max width".to_string());
        assert!(problems.is_empty(), "{}", problems.join("\n  - "));
        return;
    };
    if workspace.rect.w < 40.0 || workspace.rect.h < 100.0 {
        problems.push(format!(
            "conflict-document collapsed/unusable at max rail width: {:?} (centre pane ends at x={canvas_right})",
            workspace.rect
        ));
    }
    if workspace.rect.right() > canvas_right + 0.5 {
        problems.push(format!(
            "conflict-document {:?} extends past the centre pane ending at x={canvas_right} at max rail width",
            workspace.rect
        ));
    }
    for key in [
        "conflict-open-editor",
        "conflict-mark-resolved",
        "conflict-workspace-close",
        "conflict-take-side-0",
    ] {
        match snap.element_by_key(key) {
            None => problems.push(format!("conflict workspace is missing {key:?}")),
            Some(action) => {
                if action.rect.w < 12.0 || action.rect.h < 14.0 {
                    problems.push(format!(
                        "conflict action {key:?} collapsed to {:?} at max rail width",
                        action.rect
                    ));
                }
                if !workspace.rect.contains(&action.rect, 1.0) {
                    problems.push(format!(
                        "conflict action {key:?} {:?} must stay inside conflict-document {:?}",
                        action.rect, workspace.rect
                    ));
                }
                if action.rect.right() > canvas_right + 0.5 {
                    problems.push(format!(
                        "conflict action {key:?} {:?} overflows the centre pane (ends at x={canvas_right}) into the rail at max rail width",
                        action.rect
                    ));
                }
            }
        }
    }
    assert!(
        problems.is_empty(),
        "{} max-rail conflict workspace problem(s):\n  - {}",
        problems.len(),
        problems.join("\n  - ")
    );
}
