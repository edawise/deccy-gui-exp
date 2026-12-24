//! Stage 7 UI polish contract: the follow-up visual bugs and clarity fixes.
//!
//! Drives the real binary headlessly and inspects the emitted tree. These tests
//! cover the cleaned toolbar/status/drawer controls, wrapped hover titles and
//! rationale, settings command containment, concise Details facts, collapse-all
//! refitting after a manual camera and the branch promoted by dragging a replay
//! slider handle.

mod common;
mod stage1b_support;

use std::fs;
use std::path::Path;
use std::time::Duration;

use common::{
    gui_tree, write_deccy_store, write_script, DecisionSpec, GitFixture, Rect, TempDir,
    TreeElement, TreeSnapshot,
};
use serde_json::{json, Value};

const STORE: &str = "/deccy-new";
const TIMEOUT: Duration = Duration::from_secs(60);

fn parse(tree: &str) -> TreeSnapshot {
    TreeSnapshot::parse(tree)
}

fn texts(snap: &TreeSnapshot) -> Vec<&str> {
    snap.elements
        .iter()
        .filter_map(|element| element.text.as_deref())
        .collect()
}

fn texts_of(snap: &TreeSnapshot, key: &str) -> Vec<String> {
    let Some(base) = snap.element_by_key(key) else {
        return Vec::new();
    };
    let prefix = format!("{}/", base.path);
    let mut out = Vec::new();
    if let Some(text) = &base.text {
        out.push(text.clone());
    }
    for element in &snap.elements {
        if element.path.starts_with(&prefix) {
            if let Some(text) = &element.text {
                out.push(text.clone());
            }
        }
    }
    out
}

fn short(id: &str) -> String {
    id.chars().take(8).collect()
}

fn center_y(rect: &Rect) -> f32 {
    rect.y + rect.h * 0.5
}

fn raw_element(tree: &str, key: &str) -> Value {
    let value: Value = serde_json::from_str(tree).expect("tree is JSON");
    value["elements"]
        .as_array()
        .expect("elements array")
        .iter()
        .find(|element| element.get("key").and_then(Value::as_str) == Some(key))
        .unwrap_or_else(|| panic!("tree is missing element key {key:?}"))
        .clone()
}

fn script_tree(
    scratch: &TempDir,
    store: &Path,
    name: &str,
    events: Vec<Value>,
    extra: &[&str],
    size: &str,
    realtime: bool,
) -> String {
    let script = write_script(
        scratch,
        &format!("{name}.script.json"),
        &Value::Array(events).to_string(),
    );
    let tree = scratch.file(&format!("{name}.tree.json"));
    let script_arg = script.to_str().expect("utf-8 script path").to_string();
    let mut args = vec!["--script", script_arg.as_str()];
    args.extend_from_slice(extra);
    if realtime {
        args.push("--realtime");
    }
    stage1b_support::gui_tree_bounded(&tree, store, size, &args, TIMEOUT)
}

fn plain_and_branch_tree(
    scratch: &TempDir,
    fixture: &GitFixture,
    name: &str,
) -> TreeSnapshot {
    let base_row = format!("vcs-row-{}", short(&fixture.base_commit));
    let events = vec![
        json!({"t": 0.1, "type": "move", "key": base_row, "wait_s": 4.0}),
        json!({"t": 0.3, "type": "move", "key": "history-overlay"}),
        json!({"t": 0.5, "type": "tap", "key": "vcs-branch-feature", "wait_s": 2.0}),
        json!({"t": 0.8, "type": "tap", "key": "vcs-branch-main", "wait_s": 2.0}),
    ];
    parse(&script_tree(
        scratch,
        fixture.root(),
        name,
        events,
        &[],
        "1440x900",
        false,
    ))
}

/// A store with one rationale-less orphan decision whose id is a known
/// 32-character id, for checking Details/Rationale duplicate suppression.
fn no_rationale_store(label: &str) -> (TempDir, String) {
    let temp = TempDir::new(label);
    let id = "zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz".to_string();
    write_deccy_store(
        temp.path(),
        &[DecisionSpec {
            id: id.clone(),
            kind_type: "text".to_string(),
            title: "rationale-less orphan".to_string(),
            rationale: "unused".to_string(),
            claim_path: "artifacts/claims/orphan.md".to_string(),
            claim_content: "// orphan\n".to_string(),
        }],
        &[],
    );
    let record_path = temp
        .path()
        .join(format!(".deccy/nodes/{id}.json"));
    let mut record: Value =
        serde_json::from_str(&fs::read_to_string(&record_path).expect("read node record"))
            .expect("node record is JSON");
    record["rationale"] = Value::Null;
    fs::write(
        &record_path,
        serde_json::to_string_pretty(&record).expect("encode node record"),
    )
    .expect("write rationale-less record");
    (temp, id)
}

// ---------------------------------------------------------------------------
// 1. Toolbar / status / drawer cleanup and icon sizing
// ---------------------------------------------------------------------------

#[test]
fn toolbar_status_drawer_and_icons_are_cleaned_up() {
    let scratch = TempDir::new("stage7-chrome");
    let tree = gui_tree(
        &scratch,
        "chrome.json",
        Path::new(STORE),
        "1440x900",
        &[],
    );
    let snap = parse(&tree);

    // No app-name title above the store folder; the folder is the only left
    // toolbar label and gets a titlebar inset so the window controls cannot
    // cover it.
    assert!(
        !texts(&snap).iter().any(|text| *text == "deccy-gui"),
        "the deccy-gui toolbar label must be gone"
    );
    let store = snap
        .element_by_key("store-name")
        .expect("toolbar store-name exists");
    assert_eq!(store.text.as_deref(), Some("deccy-new"));
    assert!(
        store.rect.y < 44.0,
        "store folder must sit in the toolbar: {:?}",
        store.rect
    );

    // The status bar no longer repeats the project folder at bottom left.
    let toggle = snap
        .element_by_key("drawer-toggle")
        .expect("single status-bar drawer arrow toggle");
    let status = snap.parent_of(toggle).expect("drawer-toggle is in status bar");
    let status_prefix = format!("{}/", status.path);
    for element in &snap.elements {
        if element.path.starts_with(&status_prefix)
            && element.text.as_deref() == Some("deccy-new")
        {
            panic!(
                "status bar must not repeat the store folder name at bottom left: {:?}",
                element.rect
            );
        }
    }

    // No separate "search" caption beside the search field.
    assert!(
        !snap
            .elements
            .iter()
            .any(|element| element.role == "text" && element.text.as_deref() == Some("search")),
        "the toolbar must not render a separate 'search' caption"
    );
    let search = snap.element_by_key("search").expect("search textbox");
    assert!(search.rect.w > 100.0 && search.rect.h >= 24.0);
    let raw_search = raw_element(&tree, "search");
    let baseline = raw_search
        .get("baseline")
        .and_then(Value::as_f64)
        .expect("search textbox reports baseline");
    let ratio = (baseline - search.rect.y as f64) / search.rect.h as f64;
    assert!(
        (0.58..=0.78).contains(&ratio),
        "search placeholder baseline must be vertically centred, ratio {ratio:.3} baseline {baseline} rect {:?}",
        search.rect
    );

    // Settings gear glyph is large enough for a 28px icon button.
    let gear = snap
        .elements
        .iter()
        .find(|element| {
            element.text.as_deref() == Some("⚙")
                && element.path.starts_with(&format!("{}/", snap.element_by_key("settings-button").unwrap().path))
        })
        .expect("settings button has a gear glyph");
    assert!(
        gear.text_size.unwrap_or(0.0) >= 16.0,
        "settings gear text size is too small: {:?}",
        gear.text_size
    );

    // Exactly one drawer toggle: the status bar arrow; no drawer-header open
    // button and no text word beside the arrow.
    assert!(
        snap.element_by_key("drawer-open-toggle").is_none(),
        "the duplicate drawer-header open button must be gone"
    );
    assert!(
        !texts(&snap)
            .iter()
            .any(|text| *text == "▴ open" || *text == "▾ close" || *text == "▴ drawer"),
        "drawer toggle text labels must be replaced by the arrow only"
    );
    assert_eq!(texts_of(&snap, "drawer-toggle"), vec!["▴".to_string()]);

    let opened = parse(&script_tree(
        &scratch,
        Path::new(STORE),
        "drawer-open",
        vec![json!({"t": 0.1, "type": "tap", "key": "drawer-toggle"})],
        &[],
        "1440x900",
        false,
    ));
    assert_eq!(texts_of(&opened, "drawer-toggle"), vec!["▾".to_string()]);
    assert!(opened.element_by_key("drawer-open-toggle").is_none());
}

// ---------------------------------------------------------------------------
// 2. Read-only labels and the actions menu without a description
// ---------------------------------------------------------------------------

#[test]
fn read_only_labels_are_clear_and_actions_menu_has_no_description() {
    let fixture = GitFixture::new();
    let scratch = TempDir::new("stage7-readonly");
    let main_row = format!("vcs-row-{}", short(&fixture.main_commit));
    let tree = script_tree(
        &scratch,
        fixture.root(),
        "readonly-actions",
        vec![
            json!({"t": 0.1, "type": "tap", "key": main_row, "wait_s": 4.0}),
            json!({"t": 0.4, "type": "tap", "key": "actions-button", "wait_s": 1.0}),
        ],
        &[],
        "1440x900",
        false,
    );
    let snap = parse(&tree);

    assert_eq!(
        texts_of(&snap, "history-readonly"),
        vec!["revision · read-only".to_string()],
        "history scope indicator must say what the scope is"
    );
    assert_eq!(
        texts_of(&snap, "history-return-working-tree"),
        vec!["return to working tree".to_string()],
        "the return button must name its destination"
    );

    let actions = snap.element_by_key("actions-menu").expect("actions menu");
    let prefix = format!("{}/", actions.path);
    let action_texts: Vec<&str> = snap
        .elements
        .iter()
        .filter(|element| element.path.starts_with(&prefix))
        .filter_map(|element| element.text.as_deref())
        .collect();
    assert!(
        !action_texts.iter().any(|text| {
            let lower = text.to_lowercase();
            lower.contains("revision") || lower.contains("working tree")
        }),
        "actions menu must not carry a revision description: {action_texts:?}"
    );
    assert!(snap.element_by_key("actions-revision-note").is_none());
    assert!(snap.element_by_key("action-validate").is_none());
    assert!(action_texts.contains(&"expand all"));
    assert!(action_texts.contains(&"collapse all"));
}

// ---------------------------------------------------------------------------
// 3. Long hover titles stay inside the popover
// ---------------------------------------------------------------------------

#[test]
fn long_hover_title_wraps_inside_the_popover() {
    let temp = TempDir::new("stage7-long-hover");
    let title = format!(
        "storage: {} {}",
        "a very long decision title that must wrap inside the hover popover ".repeat(3),
        "unbroken-title-token".repeat(4)
    );
    write_deccy_store(
        temp.path(),
        &[DecisionSpec {
            id: "zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz".to_string(),
            kind_type: "storage".to_string(),
            title: title.clone(),
            rationale: "short rationale\n".to_string(),
            claim_path: "artifacts/claims/hover.md".to_string(),
            claim_content: "// hover\n".to_string(),
        }],
        &[],
    );
    let scratch = TempDir::new("stage7-long-hover-scratch");
    let tree = gui_tree(
        &scratch,
        "hover.json",
        temp.path(),
        "1440x900",
        &["--scene", "hover"],
    );
    let snap = parse(&tree);
    let hover = snap.element_by_key("hover-card").unwrap_or_else(|| panic!("hover popover missing; keys: {:?}; texts: {:?}", snap.elements.iter().filter_map(|e| e.key.clone()).collect::<Vec<_>>(), texts(&snap)));
    let title_el = snap
        .elements
        .iter()
        .find(|element| {
            element.path.starts_with(&format!("{}/", hover.path))
                && element.text.as_deref() == Some(title.as_str())
        })
        .unwrap_or_else(|| panic!("hover popover must contain the full title: {:?}", texts_of(&snap, "hover-card")));
    assert!(
        title_el.rect.right() <= hover.rect.right() + 0.5
            && title_el.rect.x >= hover.rect.x - 0.5,
        "long hover title {:?} must stay inside hover-card {:?}",
        title_el.rect,
        hover.rect
    );
    assert!(
        title_el.rect.h > 35.0,
        "long hover title must wrap across lines, got {:?}",
        title_el.rect
    );
}

// ---------------------------------------------------------------------------
// 4. Wrapped rationale and concise, non-duplicated Details
// ---------------------------------------------------------------------------

#[test]
fn long_rationale_wraps_inside_the_inspector() {
    let temp = TempDir::new("stage7-long-rationale");
    let id = "yyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyy";
    let rationale = format!(
        "LONG_RATIONALE_START {}\n\n{}",
        "This rationale paragraph must wrap inside the inspector rail instead of running off the side. ".repeat(8),
        "unbroken_rationale_token_".repeat(18)
    );
    write_deccy_store(
        temp.path(),
        &[DecisionSpec {
            id: id.to_string(),
            kind_type: "storage".to_string(),
            title: "long rationale node".to_string(),
            rationale: rationale.clone(),
            claim_path: "artifacts/claims/long.md".to_string(),
            claim_content: "// long rationale\n".to_string(),
        }],
        &[],
    );
    let scratch = TempDir::new("stage7-long-rationale-scratch");
    let tree = script_tree(
        &scratch,
        temp.path(),
        "rationale",
        vec![
            json!({"t": 0.1, "type": "key", "name": "j"}),
            json!({"t": 0.3, "type": "tap", "key": "inspector-tab-rationale"}),
        ],
        &[],
        "1440x900",
        false,
    );
    let snap = parse(&tree);
    let panel = snap
        .element_by_key("inspector-rationale")
        .unwrap_or_else(|| panic!("rationale tab body missing; texts: {:?}", texts(&snap)));
    let prose = snap
        .elements
        .iter()
        .find(|element| {
            element.path.starts_with(&format!("{}/", panel.path))
                && element
                    .text
                    .as_deref()
                    .is_some_and(|text| text.contains("LONG_RATIONALE_START"))
        })
        .unwrap_or_else(|| panic!("rationale prose missing: {:?}", texts_of(&snap, "inspector-rationale")));
    assert!(
        prose.rect.right() <= panel.rect.right() + 0.5 && prose.rect.x >= panel.rect.x - 0.5,
        "wrapped rationale prose {:?} must stay inside inspector-rationale {:?}",
        prose.rect,
        panel.rect
    );
    assert!(
        prose.rect.h > 40.0,
        "rationale prose must occupy multiple wrapped lines, got {:?}",
        prose.rect
    );
    assert!(
        prose.text.as_deref().is_some_and(|text| text.contains(&rationale)),
        "wrapped rationale must keep the complete prose"
    );
}

#[test]
fn details_and_rationale_do_not_repeat_ids_or_missing_rationale() {
    let (temp, id) = no_rationale_store("stage7-details");
    let scratch = TempDir::new("stage7-details-scratch");

    let details = parse(&script_tree(
        &scratch,
        temp.path(),
        "details",
        vec![json!({"t": 0.1, "type": "key", "name": "j"})],
        &[],
        "1440x900",
        false,
    ));
    let details_texts: Vec<String> = details
        .elements
        .iter()
        .filter(|element| {
            element.path.starts_with(&format!(
                "{}/",
                details.element_by_key("inspector-details").expect("details body").path
            ))
        })
        .filter_map(|element| element.text.clone())
        .collect();
    assert_eq!(
        details_texts.iter().filter(|text| *text == &id).count(),
        1,
        "the full node id must appear exactly once in Details, got {details_texts:?}"
    );
    assert_eq!(
        details_texts.iter().filter(|text| *text == &id[..8]).count(),
        0,
        "Details must not add a second short-id row, got {details_texts:?}"
    );
    assert_eq!(
        details_texts.iter().filter(|text| *text == "no rationale").count(),
        1,
        "Details must state no rationale once, got {details_texts:?}"
    );
    assert_eq!(
        details_texts.iter().filter(|text| *text == "orphan").count(),
        1,
        "Details must state orphan once in the status strip, got {details_texts:?}"
    );
    assert!(
        !details_texts.iter().any(|text| text == "findings"
            || text.starts_with("no-rationale")
            || text.starts_with("orphan ")),
        "simple strip findings must not be repeated in Inline Findings: {details_texts:?}"
    );

    let rationale = parse(&script_tree(
        &scratch,
        temp.path(),
        "rationale-tab",
        vec![
            json!({"t": 0.1, "type": "key", "name": "j"}),
            json!({"t": 0.3, "type": "tap", "key": "inspector-tab-rationale"}),
        ],
        &[],
        "1440x900",
        false,
    ));
    assert!(
        rationale.element_by_key("inspector-status").is_none(),
        "the Rationale tab must not repeat the Details warning strip"
    );
    assert_eq!(
        texts(&rationale)
            .iter()
            .filter(|text| **text == "no rationale")
            .count(),
        1,
        "no rationale must appear once in the rationale tab: {:?}",
        texts(&rationale)
    );
}

// ---------------------------------------------------------------------------
// 5. Collapse all refits even after pan/zoom
// ---------------------------------------------------------------------------

#[test]
fn collapse_all_refits_after_manual_pan_and_zoom() {
    let scratch = TempDir::new("stage7-collapse");
    let events = vec![
        json!({"t": 0.05, "type": "key", "name": "h"}),
        json!({"t": 0.1, "type": "wheel", "x": 350.0, "y": 280.0, "dy": -120}),
        json!({"t": 0.2, "type": "wheel", "x": 350.0, "y": 280.0, "dy": -120}),
        json!({"t": 0.3, "type": "wheel", "x": 500.0, "y": 350.0, "dy": 120, "shift": true}),
        json!({"t": 0.4, "type": "wheel", "x": 500.0, "y": 350.0, "dy": 120, "shift": true}),
        json!({"t": 0.5, "type": "tap", "key": "actions-button", "wait_s": 1.0}),
        json!({"t": 0.7, "type": "tap", "key": "action-collapse-all", "wait_s": 1.0}),
    ];
    let tree = script_tree(
        &scratch,
        Path::new(STORE),
        "collapse-after-camera",
        events,
        &[],
        "1440x900",
        false,
    );
    let snap = parse(&tree);
    let canvas = snap.element_by_key("graph-canvas").expect("graph canvas");
    let cards: Vec<&TreeElement> = snap
        .elements
        .iter()
        .filter(|element| {
            element
                .key
                .as_deref()
                .is_some_and(|key| key.starts_with("card-") && !key.contains(':'))
        })
        .collect();
    assert!(!cards.is_empty(), "collapse all must keep the root cards");
    assert!(
        cards
            .iter()
            .all(|card| canvas.rect.contains(&card.rect, 0.5)),
        "collapse all must refit the graph so cards stay inside the viewport; canvas {:?} cards {:?}",
        canvas.rect,
        cards.iter().map(|card| card.rect).collect::<Vec<_>>()
    );
}

// ---------------------------------------------------------------------------
// 6. Long agent command stays inside settings and composer dialogs
// ---------------------------------------------------------------------------

#[test]
fn long_agent_command_wraps_inside_settings_and_agent_dialogs() {
    let temp = TempDir::new("stage7-long-command");
    write_deccy_store(
        temp.path(),
        &[DecisionSpec {
            id: "xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx".to_string(),
            kind_type: "text".to_string(),
            title: "command node".to_string(),
            rationale: "short rationale\n".to_string(),
            claim_path: "artifacts/claims/command.md".to_string(),
            claim_content: "// command\n".to_string(),
        }],
        &[],
    );
    let long_arg = "very-long-agent-command-argument-".repeat(18);
    let settings = json!({
        "agent": {
            "command": ["/usr/bin/env", "node", long_arg]
        }
    });
    fs::write(
        temp.path().join(".deccy/settings.json"),
        serde_json::to_string_pretty(&settings).expect("encode settings"),
    )
    .expect("write settings");
    let scratch = TempDir::new("stage7-long-command-scratch");
    for size in ["1440x900", "900x600"] {
        for (scene, dialog_key, preview_key) in [
            ("settings", "settings-dialog", "settings-agent-command"),
            ("agent", "agent-dialog", "agent-command-preview"),
        ] {
            let tree = gui_tree(
                &scratch,
                &format!("long-command-{scene}-{size}.json"),
                temp.path(),
                size,
                &["--scene", scene],
            );
            let snap = parse(&tree);
            let dialog = snap.element_by_key(dialog_key).expect("dialog");
            assert!(
                dialog.rect.x >= -0.5
                    && dialog.rect.right() <= snap.viewport.0 + 0.5
                    && dialog.rect.bottom() <= snap.viewport.1 + 0.5,
                "{size} {scene}: dialog {:?} must stay inside viewport {:?}",
                dialog.rect,
                snap.viewport
            );
            let preview = snap
                .element_by_key(preview_key)
                .unwrap_or_else(|| panic!("{size} {scene}: missing {preview_key}"));
            assert!(
                preview.rect.x >= dialog.rect.x - 0.5
                    && preview.rect.right() <= dialog.rect.right() + 0.5,
                "{size} {scene}: preview viewport {:?} must stay inside dialog {:?}",
                preview.rect,
                dialog.rect
            );
            let command = snap
                .elements
                .iter()
                .find(|element| {
                    element.path.starts_with(&format!("{}/", preview.path))
                        && element
                            .text
                            .as_deref()
                            .is_some_and(|text| text.contains(&long_arg))
                })
                .unwrap_or_else(|| {
                    panic!(
                        "{size} {scene}: long command text missing under {preview_key}: {:?}",
                        texts_of(&snap, preview_key)
                    )
                });
            assert!(
                command.rect.x >= preview.rect.x - 0.5
                    && command.rect.right() <= preview.rect.right() + 0.5,
                "{size} {scene}: long command {:?} must wrap inside {preview_key} {:?}",
                command.rect,
                preview.rect
            );
        }
    }
}

// ---------------------------------------------------------------------------
// 7. Using another branch's replay slider makes it the active slider
// ---------------------------------------------------------------------------

#[test]
fn dragging_another_branch_slider_promotes_that_branch_and_solidifies_its_handle() {
    let fixture = GitFixture::new();
    let scratch = TempDir::new("stage7-slider");
    let baseline = plain_and_branch_tree(&scratch, &fixture, "slider-baseline");

    let feature_handle = baseline
        .element_by_key("replay-handle-feature")
        .expect("feature replay handle");
    let main_handle = baseline
        .element_by_key("replay-handle-main")
        .expect("main replay handle");
    assert!(
        feature_handle.rect.w <= 13.0,
        "feature handle starts inactive: {:?}",
        feature_handle.rect
    );
    assert!(
        main_handle.rect.w >= 15.0,
        "primary main handle starts active/solid: {:?}",
        main_handle.rect
    );
    let base_row = baseline
        .element_by_key(&format!("vcs-row-{}", short(&fixture.base_commit)))
        .expect("base revision row");
    let dy = center_y(&base_row.rect) - center_y(&feature_handle.rect);

    let base_row_key = format!("vcs-row-{}", short(&fixture.base_commit));
    let events = vec![
        json!({"t": 0.1, "type": "move", "key": base_row_key, "wait_s": 4.0}),
        json!({"t": 0.3, "type": "move", "key": "history-overlay"}),
        json!({"t": 0.5, "type": "tap", "key": "vcs-branch-feature", "wait_s": 2.0}),
        json!({"t": 0.8, "type": "tap", "key": "vcs-branch-main", "wait_s": 2.0}),
        json!({
            "t": 1.2,
            "type": "drag",
            "key": "replay-handle-feature",
            "dx": 0.0,
            "dy": dy,
            "dur": 0.2
        }),
        json!({"t": 2.0, "type": "mark", "name": "settled", "wait_s": 1.0}),
    ];
    let dragged = parse(&script_tree(
        &scratch,
        fixture.root(),
        "slider-dragged",
        events,
        &[],
        "1440x900",
        true,
    ));

    let feature_after = dragged
        .element_by_key("replay-handle-feature")
        .expect("feature handle after drag");
    let main_after = dragged
        .element_by_key("replay-handle-main")
        .expect("main handle after drag");
    assert!(
        feature_after.rect.w >= 15.0,
        "the dragged slider branch must become primary with the solid handle: {:?}",
        feature_after.rect
    );
    assert!(
        main_after.rect.w <= 13.0,
        "the previously active branch handle must return to inactive: {:?}",
        main_after.rect
    );
    assert!(
        dragged.element_by_key("history-readonly").is_some(),
        "promoting the non-current feature branch makes the displayed snapshot historical/read-only"
    );
    let base_row_after = dragged
        .element_by_key(&base_row_key)
        .expect("base row after drag");
    assert!(
        (center_y(&feature_after.rect) - center_y(&base_row_after.rect)).abs() <= base_row_after.rect.h,
        "dragged feature handle must land on the base row: handle {:?} row {:?}",
        feature_after.rect,
        base_row_after.rect
    );
}
