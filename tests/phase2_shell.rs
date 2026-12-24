//! Phase 2 acceptance: chrome, shell and background plumbing.
//!
//! These tests drive the real binary headlessly with Rune's tooling flags
//! (`--tree`, `--snap`, `--size`) and inspect the emitted element tree as plain
//! JSON text. They intentionally avoid exact styling, pane widths and internal
//! API names: only user-visible chrome and the loaded store's own data.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

const FIXTURE_STORE: &str = "/deccy-new";
const VIEWPORT: &str = "1440x900";

static TEMP_COUNTER: AtomicUsize = AtomicUsize::new(0);

/// A unique scratch directory removed when the test ends (also on panic).
struct Scratch {
    path: PathBuf,
}

impl Scratch {
    fn new(label: &str) -> Self {
        let n = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "deccy-gui-phase2-{label}-{}-{n}",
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

fn run(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_deccy-gui"))
        .args(args)
        .output()
        .expect("run deccy-gui binary")
}

/// Run the binary with `--tree` plus `args` and return the element tree JSON.
fn tree_with(scratch: &Scratch, name: &str, args: &[&str]) -> String {
    let tree = scratch.file(name);
    let mut argv = vec!["--tree", tree.to_str().unwrap()];
    argv.extend_from_slice(args);
    let out = run(&argv);
    assert!(
        out.status.success(),
        "deccy-gui --tree exited with {:?}\nstderr:\n{}",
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

/// Run the binary with `--tree` and return the element tree JSON as text.
fn tree_for(scratch: &Scratch, size: &str, store: &Path) -> String {
    tree_with(
        scratch,
        "tree.json",
        &["--size", size, store.to_str().unwrap()],
    )
}

/// Copy the fixture store's data into a scratch store and write our own
/// `settings.json`. The mounted fixture is read-only and its settings are not
/// ours to depend on, so a test that needs a particular setting builds the
/// store it needs instead of asserting the fixture happens to match.
fn fixture_store_with_settings(scratch: &Scratch, settings: &str) -> PathBuf {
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
    fs::write(deccy.join("settings.json"), settings).expect("write scratch settings");
    store
}

/// Render one named `--scene` at the standard viewport.
fn scene_tree(scratch: &Scratch, scene: &str, store: &Path) -> String {
    tree_with(
        scratch,
        &format!("scene-{scene}.json"),
        &[
            "--scene",
            scene,
            "--size",
            VIEWPORT,
            store.to_str().unwrap(),
        ],
    )
}

/// Write `script` and render the tree after replaying it headlessly.
fn script_tree(scratch: &Scratch, name: &str, script: &str, store: &Path) -> String {
    let path = scratch.file(&format!("{name}.script.json"));
    fs::write(&path, script).expect("write the input script");
    tree_with(
        scratch,
        &format!("{name}.tree.json"),
        &[
            "--script",
            path.to_str().unwrap(),
            "--size",
            VIEWPORT,
            store.to_str().unwrap(),
        ],
    )
}

/// Whether a keyed element is in the tree.
fn has_key(tree: &str, key: &str) -> bool {
    tree.contains(&format!("\"key\": \"{key}\""))
}

fn assert_key(tree: &str, key: &str) {
    assert!(
        has_key(tree, key),
        "expected a keyed element {key:?}\ntree (truncated):\n{}",
        truncate(tree, 4000)
    );
}

/// Count keyed elements in the `elements` array whose key starts with
/// `prefix` (e.g. `rail-`). The tree also carries a duplicate accessibility
/// tree, so counting raw text would double every element.
fn count_keys(tree: &str, prefix: &str) -> usize {
    let value: serde_json::Value = serde_json::from_str(tree).expect("the tree is JSON");
    value["elements"]
        .as_array()
        .expect("the tree has an elements array")
        .iter()
        .filter(|element| {
            element
                .get("key")
                .and_then(|key| key.as_str())
                .is_some_and(|key| key.starts_with(prefix))
        })
        .count()
}

/// Loose, case-insensitive substring check over the raw tree JSON. The tree is
/// JSON text, so ASCII needles match whether they are element text or path
/// fields; no JSON parser or new dependency is needed.
fn assert_mentions(tree: &str, needle: &str) {
    let haystack = tree.to_lowercase();
    let needle_lower = needle.to_lowercase();
    assert!(
        haystack.contains(&needle_lower),
        "expected the element tree to mention {needle:?}\ntree (truncated):\n{}",
        truncate(tree, 4000)
    );
}

fn truncate(text: &str, max: usize) -> String {
    if text.len() <= max {
        text.to_string()
    } else {
        // Keep the beginning and the end; the end holds the last elements.
        // Slice by characters so multi-byte text (the tree has `·`) is safe.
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
}

/// Read a node title from the fixture store so the expected label comes from
/// the data rather than being invented by the test.
fn fixture_node_title(id: &str) -> String {
    let path = Path::new(FIXTURE_STORE)
        .join(".deccy/nodes")
        .join(format!("{id}.json"));
    let text = fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("read fixture node {}: {error}", path.display()));
    json_string_field(&text, "title")
        .unwrap_or_else(|| panic!("fixture node {id} has no title field"))
}

/// Tiny extractor for one top-level `"field": "value"` pair in a JSON document.
fn json_string_field(text: &str, field: &str) -> Option<String> {
    let key = format!("\"{field}\"");
    let start = text.find(&key)? + key.len();
    let rest = &text[start..];
    let colon = rest.find(':')?;
    let rest = rest[colon + 1..].trim_start();
    let rest = rest.strip_prefix('"')?;
    let mut value = String::new();
    let mut chars = rest.chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => return Some(value),
            '\\' => match chars.next()? {
                'n' => value.push('\n'),
                't' => value.push('\t'),
                'r' => value.push('\r'),
                other => value.push(other),
            },
            other => value.push(other),
        }
    }
    None
}

#[test]
fn chrome_renders_for_loaded_store() {
    let scratch = Scratch::new("chrome");
    let tree = tree_for(&scratch, VIEWPORT, Path::new(FIXTURE_STORE));

    // App title and the store it loaded.
    assert_mentions(&tree, "deccy-gui");
    assert_mentions(&tree, "deccy-new");

    // Stage 2 removes the numeric count dump from the status bar; the store
    // identity and graph cards still show it loaded.
    assert!(
        !tree.contains("97 nodes"),
        "numeric node counts must not appear in the Stage 2 shell"
    );

    // Toolbar affordances: search, actions and filters.
    assert_mentions(&tree, "search");
    assert_mentions(&tree, "actions");
    assert_mentions(&tree, "filters");

    // Drawer tabs.
    assert_mentions(&tree, "Terminal");
    assert_mentions(&tree, "Outputs");
    assert_mentions(&tree, "Agent");

    // Stage 2 removes the left rail (including its collapsed-nodes list) and
    // the graph defaults to collapsed expansion, so arbitrary hidden fixture
    // nodes are no longer visible. Assert a real card that the graph actually
    // renders instead: its key and the fixture node's own title.
    let value: serde_json::Value = serde_json::from_str(&tree).expect("tree is JSON");
    let visible_id = value["elements"]
        .as_array()
        .expect("tree has an elements array")
        .iter()
        .filter_map(|element| element.get("key").and_then(|key| key.as_str()))
        .filter_map(|key| key.strip_prefix("card-"))
        .find(|id| !id.contains(':'))
        .expect("the loaded fixture store must render at least one real graph card");
    assert_key(&tree, &format!("card-{visible_id}"));
    let title = fixture_node_title(visible_id);
    assert!(
        !title.is_empty(),
        "visible fixture card {visible_id} has an empty title"
    );
    assert_mentions(&tree, &title);
}

#[test]
fn missing_store_starts_without_crashing() {
    let scratch = Scratch::new("missing");
    let missing = scratch.file("no-such-store");
    let tree = tree_for(&scratch, "400x300", &missing);

    let lower = tree.to_lowercase();
    let explained = ["no deccy store", "not found", "missing", "empty"]
        .iter()
        .any(|needle| lower.contains(needle));
    assert!(
        explained,
        "missing-store startup should explain the empty state\ntree (truncated):\n{}",
        truncate(&tree, 4000)
    );
}

#[test]
fn snapshot_writes_a_valid_png() {
    let scratch = Scratch::new("snap");
    let png = scratch.file("shell.png");
    let out = run(&[
        "--snap",
        png.to_str().unwrap(),
        "--size",
        VIEWPORT,
        FIXTURE_STORE,
    ]);
    assert!(
        out.status.success(),
        "deccy-gui --snap exited with {:?}\nstderr:\n{}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );

    let bytes = fs::read(&png).expect("snapshot file was written");
    assert!(
        bytes.len() > 100,
        "snapshot PNG is suspiciously small: {} bytes",
        bytes.len()
    );
    assert_eq!(
        &bytes[..8],
        &[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a],
        "snapshot does not start with the PNG signature"
    );
}

// ---------------------------------------------------------------------------
// Added by the Phase 2 review: criteria the contract above did not encode.
// ---------------------------------------------------------------------------

/// Toolbar controls, drawer tabs and the remaining pads are real keyed
/// elements; the left rail/grip and the status-bar count dump are gone.
#[test]
fn toolbar_drawer_and_status_bar_expose_the_planned_chrome() {
    let scratch = Scratch::new("chrome-keys");
    let tree = tree_for(&scratch, VIEWPORT, Path::new(FIXTURE_STORE));

    for key in [
        "search",
        "history-button",
        "diff-button",
        "actions-button",
        "filters-button",
        "settings-button",
        "reload-button",
        "drawer-tab-Terminal",
        "drawer-tab-Outputs",
        "drawer-tab-Agent",
        "drawer-toggle",
        "right-grip",
        "history-overlay",
    ] {
        assert_key(&tree, key);
    }
    assert!(
        !has_key(&tree, "left-grip"),
        "the left rail and its grip must be removed"
    );
    assert!(
        !has_key(&tree, "drawer-grip"),
        "the drawer resize grip is only mounted while the drawer is open"
    );
    assert!(
        !has_key(&tree, "reset-button"),
        "reset is only shown after manual card positions exist"
    );

    assert!(
        !tree.contains("97 nodes · 37 decisions · 60 connectors"),
        "status bar should not report the loaded model's counts"
    );
    assert!(
        !tree.contains("97 nodes"),
        "status bar should not report numeric counts"
    );
}

/// Each named scene must open the overlay it is named for, with its real rows
/// (not just an injected label).
#[test]
fn each_scene_renders_its_real_overlay() {
    let scratch = Scratch::new("scenes");
    let store = Path::new(FIXTURE_STORE);
    let cases: &[(&str, &str, &[&str])] = &[
        ("history", "history-overlay", &["History"]),
        (
            "settings",
            "settings-dialog",
            &["hide connectors", "group by type", "agent command"],
        ),
        ("actions", "actions-menu", &["expand all", "collapse all"]),
        (
            "filters",
            "filters-menu",
            &["stale", "drift", "problems", "clear filters"],
        ),
        (
            "agent",
            "agent-composer",
            &["ask agent", "note", "command", "run agent"],
        ),
        (
            "context",
            "context-menu",
            &["copy id", "centre on card", "validate store"],
        ),
        ("hover", "hover-card", &[]),
        ("drawer", "drawer-tab-Outputs", &["no output yet"]),
    ];
    for (scene, key, labels) in cases {
        let tree = scene_tree(&scratch, scene, store);
        assert_key(&tree, key);
        for label in *labels {
            assert_mentions(&tree, label);
        }
    }
}

/// Stage 2 canonical menus: Compare and Conflicts only live in the toolbar;
/// hide connectors/group by type only live in the settings modal.
#[test]
fn menus_have_no_duplicate_controls() {
    let scratch = Scratch::new("menus-canonical");
    let store = Path::new(FIXTURE_STORE);

    let actions = scene_tree(&scratch, "actions", store);
    for key in ["actions-menu", "action-expand-all", "action-collapse-all"] {
        assert_key(&actions, key);
    }
    assert!(
        !has_key(&actions, "action-diff"),
        "Compare/diff must not be duplicated in the actions menu"
    );
    assert!(
        !has_key(&actions, "action-conflicts"),
        "Conflicts must not be duplicated in the actions menu"
    );

    let filters = scene_tree(&scratch, "filters", store);
    for key in [
        "filters-menu",
        "filter-stale",
        "filter-drift",
        "filter-problems",
    ] {
        assert_key(&filters, key);
    }
    assert!(
        !has_key(&filters, "filter-hide-connectors"),
        "hide connectors belongs only to the settings modal"
    );
    assert!(
        !has_key(&filters, "filter-group-by-type"),
        "group by type belongs only to the settings modal"
    );
    assert_mentions(&filters, "clear filters");

    let settings = scene_tree(&scratch, "settings", store);
    assert_key(&settings, "settings-dialog");
    assert_key(&settings, "open-settings-json");
    assert_mentions(&settings, "hide connectors");
    assert_mentions(&settings, "group by type");
    assert_mentions(&settings, "group layout");
    assert_mentions(&settings, "agent command");
}

const OPEN_ACTIONS: &str = r#"[{"t": 0.10, "type": "tap", "key": "actions-button"}]"#;
const OPEN_ACTIONS_THEN_ESCAPE: &str = r#"[{"t": 0.10, "type": "tap", "key": "actions-button"}, {"t": 0.20, "type": "key", "name": "Escape"}]"#;
const OPEN_SETTINGS: &str = r#"[{"t": 0.10, "type": "key", "name": ",", "cmd": true}]"#;
const OPEN_SETTINGS_THEN_ESCAPE: &str = r#"[{"t": 0.10, "type": "key", "name": ",", "cmd": true}, {"t": 0.20, "type": "key", "name": "Escape"}]"#;
const SEARCH_STORAGE: &str = r#"[
  {"t": 0.10, "type": "key", "name": "/"},
  {"t": 0.20, "type": "type", "text": "storage", "every": 0.01}
]"#;
const SEARCH_STORAGE_THEN_ESCAPE: &str = r#"[
  {"t": 0.10, "type": "key", "name": "/"},
  {"t": 0.20, "type": "type", "text": "storage", "every": 0.01},
  {"t": 0.40, "type": "key", "name": "Escape"}
]"#;
const TYPE_SHORTCUT_LETTERS: &str = r#"[
  {"t": 0.10, "type": "key", "name": "/"},
  {"t": 0.20, "type": "type", "text": "vjr", "every": 0.01}
]"#;

/// The actions menu and the settings modal open from real input and close on
/// Escape.
#[test]
fn menus_and_modals_open_from_input_and_close_on_escape() {
    let scratch = Scratch::new("dismiss");
    let store = Path::new(FIXTURE_STORE);

    let opened = script_tree(&scratch, "open-actions", OPEN_ACTIONS, store);
    assert_key(&opened, "actions-menu");
    let closed = script_tree(&scratch, "close-actions", OPEN_ACTIONS_THEN_ESCAPE, store);
    assert!(
        !has_key(&closed, "actions-menu"),
        "Escape should close the actions menu"
    );

    let opened = script_tree(&scratch, "open-settings", OPEN_SETTINGS, store);
    assert_key(&opened, "settings-dialog");
    let closed = script_tree(&scratch, "close-settings", OPEN_SETTINGS_THEN_ESCAPE, store);
    assert!(
        !has_key(&closed, "settings-dialog"),
        "Escape should close the settings modal"
    );
}

/// Printable keys typed into the focused search field append to the query and
/// never fire the single-letter shortcuts (`v` validate, `j` select, `r` reload).
#[test]
fn typing_in_search_never_runs_shortcuts() {
    let scratch = Scratch::new("typing");
    let tree = script_tree(
        &scratch,
        "typed",
        TYPE_SHORTCUT_LETTERS,
        Path::new(FIXTURE_STORE),
    );
    assert!(
        tree.contains("\"text\": \"vjr\""),
        "typed characters should reach the search field\ntree (truncated):\n{}",
        truncate(&tree, 4000)
    );
    assert!(
        !tree.contains("no deccy binary found"),
        "`v` must not start a validate action while typing\ntree (truncated):\n{}",
        truncate(&tree, 4000)
    );
    assert!(
        !tree.contains("view reset"),
        "`r` must not reset the view while typing"
    );
}

/// PLAN §1: `Esc` clears the search (one press), restoring the graph
/// spotlight (dimmed/hidden non-matches return to full opacity).
#[test]
fn escape_clears_search_and_restores_the_graph() {
    let scratch = Scratch::new("escape-search");
    let store = Path::new(FIXTURE_STORE);

    let dimmed_cards = |tree: &str| -> usize {
        let value: serde_json::Value = serde_json::from_str(tree).expect("tree JSON");
        value["elements"]
            .as_array()
            .expect("elements")
            .iter()
            .filter(|element| {
                element
                    .get("key")
                    .and_then(|key| key.as_str())
                    .is_some_and(|key| key.starts_with("card-") && !key.contains(':'))
            })
            .filter(|element| {
                element
                    .get("opacity")
                    .and_then(|opacity| opacity.as_f64())
                    .is_some_and(|opacity| opacity < 1.0)
            })
            .count()
    };
    let base_tree = tree_for(&scratch, VIEWPORT, store);
    let base_cards = count_keys(&base_tree, "card-");
    assert_eq!(count_keys(&base_tree, "rail-"), 0, "no rail rows remain");

    let filtered = script_tree(&scratch, "filtered", SEARCH_STORAGE, store);
    let after_filtered = count_keys(&filtered, "card-");
    assert!(
        dimmed_cards(&filtered) > 0 || after_filtered < base_cards,
        "searching should dim or hide non-matching graph cards"
    );

    let escaped = script_tree(&scratch, "escaped", SEARCH_STORAGE_THEN_ESCAPE, store);
    assert_eq!(
        dimmed_cards(&escaped),
        0,
        "one Escape should clear the search spotlight on every card"
    );
    assert_eq!(
        count_keys(&escaped, "card-"),
        base_cards,
        "one Escape should restore the full visible card set"
    );
    assert!(
        !escaped.contains("\"text\": \"storage\""),
        "one Escape should empty the search field"
    );
}

/// With `hideEvaluation` on, connectors are hidden from the graph cards; with
/// it off, expanding the graph draws connector cards.
#[test]
fn hidden_connectors_are_not_drawn_as_cards() {
    let scratch = Scratch::new("hidden");
    // Build the store ourselves: the mounted fixture is read-only and its
    // settings can change under us.
    let store = fixture_store_with_settings(&scratch, r#"{"hideEvaluation": true}"#);
    let node_kinds: std::collections::BTreeMap<String, String> =
        fs::read_dir(store.join(".deccy/nodes"))
            .expect("read fixture nodes")
            .flatten()
            .filter_map(|entry| {
                let text = fs::read_to_string(entry.path()).ok()?;
                let value: serde_json::Value = serde_json::from_str(&text).ok()?;
                Some((
                    value.get("id")?.as_str()?.to_string(),
                    value.get("kind")?.as_str()?.to_string(),
                ))
            })
            .collect();

    let expand_all = r#"[{"t": 0.10, "type": "tap", "key": "actions-button"}, {"t": 0.20, "type": "tap", "key": "action-expand-all"}]"#;
    let card_ids = |tree: &str| -> Vec<String> {
        let value: serde_json::Value = serde_json::from_str(tree).expect("tree JSON");
        value["elements"]
            .as_array()
            .expect("elements")
            .iter()
            .filter_map(|element| {
                let key = element.get("key").and_then(|key| key.as_str())?;
                if !key.starts_with("card-") || key.contains(':') {
                    return None;
                }
                Some(key.trim_start_matches("card-").to_string())
            })
            .collect()
    };

    let hidden = script_tree(&scratch, "hidden", expand_all, &store);
    let hidden_cards = card_ids(&hidden);
    assert!(
        !hidden_cards.is_empty(),
        "the copied fixture must draw decision cards"
    );
    assert!(
        hidden_cards
            .iter()
            .all(|id| node_kinds.get(id).map(String::as_str) != Some("connector")),
        "hideEvaluation must not draw connector cards: {:?}",
        hidden_cards
            .iter()
            .filter(|id| node_kinds.get(*id).map(String::as_str) == Some("connector"))
            .collect::<Vec<_>>()
    );

    let shown_store = fixture_store_with_settings(&scratch, r#"{"hideEvaluation": false}"#);
    // Reuse the same helper path: fixture_store_with_settings writes to the
    // same scratch path, so check the hidden run is enough and also build a
    // distinct store directory for the visible half.
    let _ = shown_store;
    let visible_store = scratch.file("visible-store");
    copy_store(&store, &visible_store);
    fs::write(
        visible_store.join(".deccy/settings.json"),
        r#"{"hideEvaluation": false}"#,
    )
    .expect("write visible settings");
    let visible = script_tree(&scratch, "visible", expand_all, &visible_store);
    let visible_cards = card_ids(&visible);
    assert!(
        visible_cards
            .iter()
            .any(|id| node_kinds.get(id).map(String::as_str) == Some("connector")),
        "the fixture has connectors; with hideEvaluation off expand-all should draw some"
    );
}

fn copy_store(from: &Path, to: &Path) {
    fs::create_dir_all(to.join(".deccy")).expect("create store copy");
    for name in ["format", "settings.json"] {
        let source = from.join(".deccy").join(name);
        if source.is_file() {
            fs::copy(&source, to.join(".deccy").join(name)).expect("copy store file");
        }
    }
    for name in ["nodes", "rationale"] {
        let source = from.join(".deccy").join(name);
        let target = to.join(".deccy").join(name);
        fs::create_dir_all(&target).expect("create store subdir");
        for entry in fs::read_dir(&source).expect("read store subdir").flatten() {
            fs::copy(entry.path(), target.join(entry.file_name())).expect("copy store entry");
        }
    }
}

/// Every scene must survive a missing store (and missing settings file) and
/// explain the empty state instead of panicking.
#[test]
fn every_scene_survives_a_missing_store() {
    let scratch = Scratch::new("missing-scenes");
    let missing = scratch.file("no-such-store");
    for scene in [
        "drawer",
        "settings",
        "actions",
        "filters",
        "agent",
        "selection",
        "context",
        "hover",
    ] {
        let tree = scene_tree(&scratch, scene, &missing);
        assert_mentions(&tree, "no store loaded");
        assert!(
            !tree.contains("97 nodes"),
            "scene {scene} invented store counts for a missing store"
        );
    }
}

// --- source scans ----------------------------------------------------------

fn manifest_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// `mod <name>;` / `pub mod <name>;` declarations, ignoring comments.
fn module_declarations(source: &str) -> Vec<String> {
    source
        .lines()
        .filter_map(|line| {
            let code = line.split("//").next().unwrap_or("").trim();
            let index = code.find("mod ")?;
            let visibility = code[..index].trim();
            if !matches!(
                visibility,
                "" | "pub" | "pub(crate)" | "pub(super)" | "pub(self)"
            ) {
                return None;
            }
            let name = code[index + "mod ".len()..]
                .trim()
                .strip_suffix(';')?
                .trim();
            if name.is_empty() || name.contains('{') {
                return None;
            }
            Some(name.to_string())
        })
        .collect()
}

fn collect_module(
    path: &Path,
    seen: &mut std::collections::BTreeSet<PathBuf>,
    out: &mut Vec<(PathBuf, String)>,
) {
    let path = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    if !seen.insert(path.clone()) {
        return;
    }
    let Ok(source) = fs::read_to_string(&path) else {
        return;
    };
    let file = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("");
    let base = if matches!(file, "main.rs" | "lib.rs" | "mod.rs") {
        path.parent().unwrap_or(Path::new(".")).to_path_buf()
    } else {
        path.with_extension("")
    };
    for module in module_declarations(&source) {
        let flat = base.join(format!("{module}.rs"));
        let nested = base.join(&module).join("mod.rs");
        if flat.exists() {
            collect_module(&flat, seen, out);
        } else if nested.exists() {
            collect_module(&nested, seen, out);
        }
    }
    out.push((path, source));
}

/// Every source the binary actually compiles, reached from `src/main.rs`.
fn compiled_sources() -> Vec<(PathBuf, String)> {
    let mut seen = std::collections::BTreeSet::new();
    let mut out = Vec::new();
    collect_module(&manifest_dir().join("src/main.rs"), &mut seen, &mut out);
    out
}

/// Lines of executable code (comments dropped) that mention `needle`.
fn code_lines<'a>(source: &'a str, needle: &'a str) -> Vec<(usize, &'a str)> {
    source
        .lines()
        .enumerate()
        .filter_map(|(index, line)| {
            let code = line.split("//").next().unwrap_or("");
            code.contains(needle).then_some((index + 1, line.trim()))
        })
        .collect()
}

/// No compiled module reintroduces the old toolkit (the uncompiled legacy
/// files may still mention it; only what `main.rs` reaches counts).
#[test]
fn compiled_sources_never_reintroduce_gpui() {
    let mut failures = Vec::new();
    for (path, source) in compiled_sources() {
        for (line, text) in code_lines(&source, "gpui") {
            failures.push(format!("{}:{line}: {text}", path.display()));
        }
    }
    assert!(
        failures.is_empty(),
        "compiled sources must not use gpui:\n{}",
        failures.join("\n")
    );
}

/// Views and key handlers stay pure: no filesystem or process work there.
#[test]
fn view_modules_do_no_file_or_process_io() {
    let ui_dir = manifest_dir().join("src/ui");
    let mut sources = vec![manifest_dir().join("src/ui.rs")];
    if let Ok(entries) = fs::read_dir(&ui_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            // Test-only modules under src/ui (e.g. stage3a_tests.rs) may read
            // source text for design-system source scans; production view
            // modules remain covered by the I/O guard.
            let is_test_module = path
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.ends_with("_tests.rs"));
            if path.extension().is_some_and(|ext| ext == "rs") && !is_test_module {
                sources.push(path);
            }
        }
    }

    let mut failures = Vec::new();
    for path in sources {
        let source = fs::read_to_string(&path).expect("read view source");
        for forbidden in ["std::process", "Command::new", "std::fs", "fs::"] {
            for (line, text) in code_lines(&source, forbidden) {
                failures.push(format!("{}:{line}: {text}", path.display()));
            }
        }
    }
    assert!(
        failures.is_empty(),
        "view/key modules must not do file or process I/O:\n{}",
        failures.join("\n")
    );
}
