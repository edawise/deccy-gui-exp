//! Phase 4 acceptance: the inspector, prose/rationale, copy and the built-in editor.
//!
//! These tests drive the real binary headlessly against the `/deccy-new` fixture
//! (or a throwaway copy of its `.deccy` store for editor writes) and read the
//! emitted element tree as JSON. They encode the user-visible contract and the
//! stable keys Phase 4 must provide; they intentionally say nothing about
//! colours, spacing or the exact widget used for a control.

use std::collections::BTreeSet;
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
            "deccy-gui-phase4-{label}-{}-{n}",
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

fn tree_for(scratch: &Scratch, name: &str, store: &Path) -> String {
    tree_with(
        scratch,
        name,
        &["--size", VIEWPORT, store.to_str().unwrap()],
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

/// On the git-backed fixture the history overlay starts open over the left of
/// the canvas; interaction scripts close it with `h` first (without moving the
/// canvas/cards) so card presses reach the graph. Temp copies without `.git`
/// do not open the overlay, so inspect the baseline tree to decide.
fn close_overlay(base_tree: &str) -> Vec<Value> {
    if has_key(base_tree, "history-overlay") {
        vec![json!({"t": 0.05, "type": "key", "name": "h"})]
    } else {
        Vec::new()
    }
}

fn with_close(base_tree: &str, events: Vec<Value>) -> String {
    let mut all = close_overlay(base_tree);
    all.extend(events);
    script(all)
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

fn element_path(element: &Value) -> Option<&str> {
    element.get("path").and_then(Value::as_str)
}

fn has_key(tree: &str, key: &str) -> bool {
    elements(tree)
        .iter()
        .any(|element| element_key(element) == Some(key))
}

fn assert_key(tree: &str, key: &str, what: &str) {
    assert!(
        has_key(tree, key),
        "expected a keyed element {key:?} ({what})\n\
         (Phase 4 must render it with `el().key({key:?})`)\ntree (truncated):\n{}",
        truncate(tree, 4000)
    );
}

fn texts(tree: &str) -> Vec<String> {
    elements(tree)
        .iter()
        .filter(|element| element.get("role").and_then(Value::as_str) == Some("text"))
        .filter_map(|element| element.get("text").and_then(Value::as_str))
        .map(str::to_string)
        .collect()
}

/// Every text at or below the element keyed `key`, in tree order.
fn texts_under_key(tree: &str, key: &str) -> Vec<String> {
    let all = elements(tree);
    let Some(base) = all.iter().find(|element| element_key(element) == Some(key)) else {
        return Vec::new();
    };
    let base_path = element_path(base).unwrap_or_default().to_string();
    let prefix = format!("{base_path}/");
    let mut out = Vec::new();
    if let Some(text) = base.get("text").and_then(Value::as_str) {
        out.push(text.to_string());
    }
    for element in all {
        if element_path(&element).is_some_and(|path| path.starts_with(&prefix)) {
            if let Some(text) = element.get("text").and_then(Value::as_str) {
                out.push(text.to_string());
            }
        }
    }
    out
}

/// All text in document order, concatenated: a paragraph split into spans still
/// contains the source words.
fn joined_text(tree: &str) -> String {
    texts(tree).join("")
}

fn assert_text_contains(tree: &str, needle: &str, why: &str) {
    let haystack = joined_text(tree).to_lowercase();
    assert!(
        haystack.contains(&needle.to_lowercase()),
        "{why}: expected text containing {needle:?}\ntext:\n{}\ntree (truncated):\n{}",
        joined_text(tree),
        truncate(tree, 4000)
    );
}

fn assert_text_absent(tree: &str, needle: &str, why: &str) {
    let haystack = joined_text(tree).to_lowercase();
    assert!(
        !haystack.contains(&needle.to_lowercase()),
        "{why}: text must not contain {needle:?}\ntext:\n{}",
        joined_text(tree)
    );
}

/// The ids of graph cards rendered in the tree, in tree order.
fn card_ids(tree: &str) -> Vec<String> {
    elements(tree)
        .iter()
        .filter_map(|element| {
            let key = element_key(element)?;
            if !key.starts_with("card-") || key.contains(':') {
                return None;
            }
            Some(key.trim_start_matches("card-").to_string())
        })
        .collect()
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
// Fixture facts (never written to)
// ---------------------------------------------------------------------------

fn fixture_graph() -> deccy::graph::Graph {
    deccy::graph::Graph::load(Path::new(FIXTURE_STORE)).expect("load the fixture graph")
}

fn short(graph: &deccy::graph::Graph, id: &str) -> String {
    let known: Vec<String> = graph.nodes.keys().cloned().collect();
    deccy::ids::abbreviate(&known, id)
}

/// A node rendered as a graph card in the baseline tree that satisfies
/// `predicate`.
fn pick_visible(
    graph: &deccy::graph::Graph,
    base: &str,
    what: &str,
    predicate: impl Fn(&deccy::graph::NodeInfo) -> bool,
) -> String {
    let cards: BTreeSet<String> = card_ids(base).into_iter().collect();
    graph
        .nodes
        .iter()
        .find(|(id, node)| cards.contains(*id) && predicate(node))
        .map(|(id, _)| id.clone())
        .unwrap_or_else(|| panic!("the fixture must have a visible node that is {what}"))
}

fn tap(id: &str) -> Value {
    tap_at(0.1, id)
}

fn tap_at(t: f64, id: &str) -> Value {
    json!({"t": t, "type": "tap", "key": id})
}

fn script(events: Vec<Value>) -> String {
    Value::Array(events).to_string()
}

/// The longest word in `text`, used as a distinctive substring to look for.
fn longest_word(text: &str) -> String {
    text.split(|c: char| !c.is_alphanumeric() && c != '-')
        .filter(|word| word.len() >= 6)
        .max_by_key(|word| word.len())
        .or_else(|| text.split_whitespace().next())
        .unwrap_or("rationale")
        .to_lowercase()
}

// ---------------------------------------------------------------------------
// Throwaway stores (editor writes happen only here)
// ---------------------------------------------------------------------------

fn copy_dir(from: &Path, to: &Path) {
    fs::create_dir_all(to).expect("create copied directory");
    for entry in fs::read_dir(from).expect("read source directory").flatten() {
        let path = entry.path();
        let target = to.join(entry.file_name());
        if path.is_dir() {
            copy_dir(&path, &target);
        } else {
            fs::copy(&path, &target).expect("copy store file");
        }
    }
}

/// A writable temp store: the fixture's `.deccy` copied in, nothing else.
fn temp_store(scratch: &Scratch) -> PathBuf {
    let store = scratch.file("store");
    copy_dir(
        &Path::new(FIXTURE_STORE).join(".deccy"),
        &store.join(".deccy"),
    );
    store
}

/// Copy one claimed file into the temp store at the same store-relative path.
fn copy_claim(store: &Path, path: &str) -> PathBuf {
    let from = Path::new(FIXTURE_STORE).join(path);
    let to = store.join(path);
    if let Some(parent) = to.parent() {
        fs::create_dir_all(parent).expect("create claim parent directory");
    }
    fs::copy(&from, &to).expect("copy claimed file into the temp store");
    to
}

fn set_setting(store: &Path, key: &str, value: Value) {
    let path = store.join(".deccy/settings.json");
    let mut settings: Value =
        serde_json::from_str(&fs::read_to_string(&path).expect("read temp settings.json"))
            .expect("temp settings.json is JSON");
    settings[key] = value;
    fs::write(
        &path,
        serde_json::to_string_pretty(&settings).expect("encode settings"),
    )
    .expect("write temp settings.json");
}

// ---------------------------------------------------------------------------
// 1. Details inspector
// ---------------------------------------------------------------------------

#[test]
fn details_inspector_shows_the_selected_nodes_real_facts() {
    let scratch = Scratch::new("details");
    let store = Path::new(FIXTURE_STORE);
    let graph = fixture_graph();
    let base = tree_for(&scratch, "base.json", store);
    let id = pick_visible(
        &graph,
        &base,
        "a decision with a title, claims and rationale",
        |node| {
            node.record.kind == deccy::record::Kind::Decision
                && !node.record.title.is_empty()
                && !node.claims.is_empty()
                && node.rationale.is_some()
        },
    );
    let node = &graph.nodes[&id];
    let short = short(&graph, &id);

    let tree = script_tree(
        &scratch,
        "selected",
        &with_close(&base, vec![tap(&format!("card-{id}"))]),
        store,
    );

    assert_key(&tree, "inspector-details", "the Details tab body");
    assert_key(&tree, "inspector-tab-details", "the Details tab button");
    assert_key(&tree, "inspector-tab-rationale", "the Rationale tab button");
    assert_key(&tree, "copy-id", "the Details copy-id control");

    assert_text_contains(&tree, &node.record.title, "Details shows the title");
    assert_text_contains(&tree, &id, "Details shows the full 32-character id");
    assert_text_contains(&tree, &short, "Details shows the short id");
    assert_text_contains(&tree, &node.record.kind_type, "Details shows the node type");
    assert_text_contains(&tree, "decision", "Details names the node kind");
    assert_text_absent(&tree, "Phase 4", "the inspector is no longer a placeholder");

    let digest_texts = texts_under_key(&tree, "inspector-digest");
    let digest_shown = digest_texts.iter().any(|text| {
        text.split_whitespace().any(|token| {
            let token = token.trim_matches(|c: char| !c.is_ascii_hexdigit());
            token.len() >= 8 && node.digest.starts_with(token)
        })
    });
    assert!(
        digest_shown,
        "the keyed inspector-digest must show the node's real digest {} (at least an 8-character prefix), got {:?}\n\
         (Phase 4 must render `el().key(\"inspector-digest\")` with the model digest)",
        node.digest, digest_texts
    );

    assert_key(&tree, "inspector-claims", "the Details claims section");
    let claims_text = texts_under_key(&tree, "inspector-claims").join("");
    assert!(
        claims_text.contains(&node.claims.len().to_string()),
        "the claims section must show the claim count {}\nclaims text: {claims_text:?}",
        node.claims.len()
    );
    for path in node.claims.keys() {
        assert!(
            claims_text.contains(path),
            "the claims section must list the claimed path {path:?}\nclaims text: {claims_text:?}"
        );
    }

    assert!(
        !has_key(&tree, "inspector-head") && !has_key(&tree, "inspector-tail"),
        "a decision's Details tab must omit the connector-only Head/Tail sections"
    );
}

#[test]
fn details_inspector_lists_connector_pins() {
    let scratch = Scratch::new("connector-details");
    let store = temp_store(&scratch);
    set_setting(&store, "hideEvaluation", json!(false));
    let graph = fixture_graph();
    let base = tree_for(&scratch, "base.json", &store);

    // Expand a visible decision until a connector card appears in the graph,
    // then select that connector card.
    let expand_keys: Vec<String> = elements(&base)
        .iter()
        .filter_map(|element| {
            let key = element_key(element)?;
            key.starts_with("expand-").then(|| key.to_string())
        })
        .take(8)
        .collect();
    assert!(
        !expand_keys.is_empty(),
        "the fixture must have an expandable visible decision"
    );

    let mut opened: Option<(String, String)> = None;
    for (index, expand) in expand_keys.iter().enumerate() {
        let tree = script_tree(
            &scratch,
            &format!("expand-{index}"),
            &with_close(&base, vec![tap(expand)]),
            &store,
        );
        if let Some(connector) = card_ids(&tree).into_iter().find(|id| {
            graph
                .nodes
                .get(id)
                .is_some_and(|node| node.record.kind == deccy::record::Kind::Connector)
        }) {
            opened = Some((expand.clone(), connector));
            break;
        }
    }
    let (expand, connector) = opened.unwrap_or_else(|| {
        panic!("expanding a visible decision must reveal a connector card; tried {expand_keys:?}")
    });
    let node = &graph.nodes[&connector];

    let mut events = close_overlay(&base);
    events.push(tap_at(0.1, &expand));
    events.push(tap_at(0.5, &format!("card-{connector}")));
    let tree = script_tree(&scratch, "connector-selected", &script(events), &store);

    assert_key(&tree, "inspector-details", "the Details tab body");
    assert_key(&tree, "inspector-head", "the connector Head section");
    assert_key(&tree, "inspector-tail", "the connector Tail section");

    let head_text = texts_under_key(&tree, "inspector-head").join("");
    assert!(
        head_text.contains(&node.record.head.len().to_string()),
        "the Head section must show its pin count {}\nhead text: {head_text:?}",
        node.record.head.len()
    );
    for pin in &node.record.head {
        assert!(
            head_text.contains(&short(&graph, &pin.id)),
            "the Head section must list pinned target {:?} (short {})\nhead text: {head_text:?}",
            pin.id,
            short(&graph, &pin.id)
        );
    }

    let tail_text = texts_under_key(&tree, "inspector-tail").join("");
    assert!(
        tail_text.contains(&node.record.tail.len().to_string()),
        "the Tail section must show its pin count {}\ntail text: {tail_text:?}",
        node.record.tail.len()
    );
    for pin in &node.record.tail {
        assert!(
            tail_text.contains(&short(&graph, &pin.id)),
            "the Tail section must list pinned target {:?} (short {})\ntail text: {tail_text:?}",
            pin.id,
            short(&graph, &pin.id)
        );
    }
}

// ---------------------------------------------------------------------------
// 2. Prose / rationale
// ---------------------------------------------------------------------------

#[test]
fn rationale_tab_shows_the_rationale_prose() {
    let scratch = Scratch::new("rationale");
    let store = Path::new(FIXTURE_STORE);
    let graph = fixture_graph();
    let base = tree_for(&scratch, "base.json", store);
    let id = pick_visible(&graph, &base, "a node with a rationale", |node| {
        node.rationale.is_some()
    });
    let pointer = graph.nodes[&id]
        .rationale
        .clone()
        .expect("picked node has a rationale pointer");
    let prose = fs::read_to_string(Path::new(FIXTURE_STORE).join(".deccy").join(&pointer))
        .expect("read the fixture rationale");
    let word = longest_word(&prose);

    let tree = script_tree(
        &scratch,
        "rationale-tab",
        &with_close(
            &base,
            vec![
                tap_at(0.1, &format!("card-{id}")),
                tap_at(0.3, "inspector-tab-rationale"),
            ],
        ),
        store,
    );

    assert_key(&tree, "inspector-rationale", "the Rationale tab body");
    assert_key(
        &tree,
        "edit-rationale",
        "the edit control beside a node with a rationale pointer",
    );
    assert_text_contains(
        &tree,
        &word,
        "the Rationale tab shows the actual prose from the rationale file",
    );
    assert_text_absent(&tree, "Phase 4", "the rationale is no longer a placeholder");
    assert_text_absent(
        &tree,
        "rationale prose opens in",
        "the old placeholder must be gone",
    );
}

#[test]
fn rationale_tab_says_no_rationale_for_a_node_without_one() {
    let scratch = Scratch::new("no-rationale");
    let store = Path::new(FIXTURE_STORE);
    let graph = fixture_graph();
    let base = tree_for(&scratch, "base.json", store);
    let id = pick_visible(&graph, &base, "a node with no rationale", |node| {
        node.rationale.is_none()
    });

    let tree = script_tree(
        &scratch,
        "no-rationale-tab",
        &with_close(
            &base,
            vec![
                tap_at(0.1, &format!("card-{id}")),
                tap_at(0.3, "inspector-tab-rationale"),
            ],
        ),
        store,
    );

    assert_key(&tree, "inspector-rationale", "the Rationale tab body");
    assert_text_contains(&tree, "no rationale", "the Rationale tab's empty state");
    assert!(
        !has_key(&tree, "edit-rationale"),
        "a node with no rationale pointer must not offer the edit control"
    );
    assert_text_absent(&tree, "Phase 4", "the rationale is no longer a placeholder");
}

#[test]
fn plain_text_rationale_renders_its_exact_content() {
    let scratch = Scratch::new("plain-rationale");
    let store = temp_store(&scratch);
    let graph = fixture_graph();
    let base = tree_for(&scratch, "base.json", &store);
    let id = pick_visible(&graph, &base, "a visible node with a rationale", |node| {
        node.rationale.is_some()
    });

    // Point the node at a non-markdown rationale with content the fixture does
    // not otherwise contain, so the assertion can only pass by rendering it.
    let pointer = format!("rationale/{id}.txt");
    let prose = "Plain-text rationale.\n  Indented line keeps its characters: PHASE4-PLAIN-TEXT\n";
    fs::write(store.join(".deccy").join(&pointer), prose).expect("write temp plain rationale");

    let node_path = store.join(".deccy/nodes").join(format!("{id}.json"));
    let mut record: Value =
        serde_json::from_str(&fs::read_to_string(&node_path).expect("read temp node record"))
            .expect("temp node record is JSON");
    record["rationale"] = json!(pointer);
    fs::write(
        &node_path,
        serde_json::to_string_pretty(&record).expect("encode node record"),
    )
    .expect("write temp node record");

    let tree = script_tree(
        &scratch,
        "plain-rationale-tab",
        &with_close(
            &base,
            vec![
                tap_at(0.1, &format!("card-{id}")),
                tap_at(0.3, "inspector-tab-rationale"),
            ],
        ),
        &store,
    );

    assert_key(&tree, "inspector-rationale", "the Rationale tab body");
    assert_text_contains(
        &tree,
        "PHASE4-PLAIN-TEXT",
        "a non-markdown rationale is rendered as plain text",
    );
}

#[test]
fn rationale_tab_shows_a_read_error_for_a_missing_file() {
    let scratch = Scratch::new("missing-rationale-file");
    let store = temp_store(&scratch);
    let graph = fixture_graph();
    let base = tree_for(&scratch, "base.json", &store);
    let id = pick_visible(&graph, &base, "a visible node", |_| true);

    // Point the node at a rationale file that does not exist: the tab must show
    // the filesystem error, not panic or silently render an empty body.
    let pointer = format!("rationale/PHASE4-MISSING-{id}.md");
    let node_path = store.join(".deccy/nodes").join(format!("{id}.json"));
    let mut record: Value =
        serde_json::from_str(&fs::read_to_string(&node_path).expect("read temp node record"))
            .expect("temp node record is JSON");
    record["rationale"] = json!(pointer);
    fs::write(
        &node_path,
        serde_json::to_string_pretty(&record).expect("encode node record"),
    )
    .expect("write temp node record");

    let tree = script_tree(
        &scratch,
        "missing-rationale-tab",
        &with_close(
            &base,
            vec![
                tap_at(0.1, &format!("card-{id}")),
                tap_at(0.3, "inspector-tab-rationale"),
            ],
        ),
        &store,
    );

    assert_key(&tree, "inspector-rationale", "the Rationale tab body");
    assert_text_contains(
        &tree,
        "could not read",
        "a missing rationale file shows the read error",
    );
}

// ---------------------------------------------------------------------------
// 3. Copy id
// ---------------------------------------------------------------------------

#[test]
fn copying_the_id_shows_the_copied_toast() {
    let scratch = Scratch::new("copy");
    let store = Path::new(FIXTURE_STORE);
    let graph = fixture_graph();
    let base = tree_for(&scratch, "base.json", store);
    let id = pick_visible(&graph, &base, "a visible node", |_| true);
    let short = short(&graph, &id);

    let tree = script_tree(
        &scratch,
        "copied",
        &with_close(
            &base,
            vec![tap_at(0.1, &format!("card-{id}")), tap_at(0.3, "copy-id")],
        ),
        store,
    );

    assert_text_contains(
        &tree,
        &format!("copied {short}"),
        "tapping copy-id copies the full id and shows the eight-character toast",
    );
}

// ---------------------------------------------------------------------------
// 4. Built-in editor
// ---------------------------------------------------------------------------

/// A visible decision with a claimed file, plus the temp store containing it
/// and the baseline tree (to decide whether the history overlay is open).
fn claim_setup(scratch: &Scratch) -> (deccy::graph::Graph, PathBuf, String, String, String) {
    let store = temp_store(scratch);
    let graph = fixture_graph();
    let base = tree_for(scratch, "base.json", &store);
    let id = pick_visible(&graph, &base, "a visible decision with a claim", |node| {
        node.record.kind == deccy::record::Kind::Decision && !node.claims.is_empty()
    });
    let claim = graph.nodes[&id]
        .claims
        .keys()
        .next()
        .cloned()
        .expect("picked node has a claim");
    copy_claim(&store, &claim);
    (graph, store, id, claim, base)
}

fn open_claim_events(base_tree: &str, id: &str, claim: &str) -> Vec<Value> {
    let mut events = close_overlay(base_tree);
    events.push(tap_at(0.1, &format!("card-{id}")));
    events.push(tap_at(0.3, &format!("claim-{claim}")));
    events
}

#[test]
fn editor_opens_a_claimed_file_with_header_and_content() {
    let scratch = Scratch::new("editor-open");
    let (graph, store, id, claim, base) = claim_setup(&scratch);
    let target = store.join(&claim);
    let original = fs::read_to_string(&target).expect("read the temp claimed file");
    let word = longest_word(&original);

    let tree = script_tree(
        &scratch,
        "opened",
        &script(open_claim_events(&base, &id, &claim)),
        &store,
    );

    assert_key(&tree, "code-editor", "the built-in editor");
    assert_key(&tree, "editor-header", "the editor header");
    assert_key(&tree, "editor-state", "the saved/dirty marker");
    assert_key(&tree, "editor-path", "the open file's path");
    assert_key(&tree, "editor-save", "the save control");
    assert_key(&tree, "editor-close", "the close control");
    assert_key(&tree, "editor-wrap", "the soft-wrap control");

    assert_eq!(
        texts_under_key(&tree, "editor-state").join("").trim(),
        "saved",
        "a freshly opened buffer matches disk and must read `saved`"
    );
    assert!(
        texts_under_key(&tree, "editor-path")
            .join("")
            .contains(claim.rsplit('/').next().unwrap_or(&claim)),
        "the editor header must show the open file's path ({claim:?})"
    );
    assert_text_contains(&tree, &word, "the editor shows the claimed file's content");
    assert!(
        graph.nodes.contains_key(&id),
        "the fixture selection must stay valid"
    );
}

#[test]
fn wrap_toggle_reports_on_then_off() {
    let scratch = Scratch::new("editor-wrap");
    let (_graph, store, id, claim, base) = claim_setup(&scratch);

    let mut events = open_claim_events(&base, &id, &claim);
    events.push(tap_at(0.5, "editor-wrap"));
    let wrapped = script_tree(&scratch, "wrapped", &script(events), &store);
    assert_text_contains(
        &wrapped,
        "wrap on",
        "toggling wrap must confirm `wrap on` (button label or feedback bar)",
    );

    let mut events = open_claim_events(&base, &id, &claim);
    events.push(tap_at(0.5, "editor-wrap"));
    events.push(tap_at(0.7, "editor-wrap"));
    let unwrapped = script_tree(&scratch, "unwrapped", &script(events), &store);
    assert_text_contains(
        &unwrapped,
        "wrap off",
        "toggling wrap twice must confirm `wrap off`",
    );
}

#[test]
fn closing_a_clean_editor_returns_to_the_graph() {
    let scratch = Scratch::new("editor-close");
    let (_graph, store, id, claim, base) = claim_setup(&scratch);

    let mut events = open_claim_events(&base, &id, &claim);
    events.push(tap_at(0.5, "editor-close"));
    let tree = script_tree(&scratch, "closed", &script(events), &store);

    assert_key(&tree, "graph-canvas", "the graph after closing the editor");
    assert!(
        !has_key(&tree, "code-editor"),
        "closing a clean editor must leave the editor\n{}",
        truncate(&tree, 4000)
    );
}

#[test]
fn dirty_editor_warns_before_discarding() {
    let scratch = Scratch::new("editor-dirty");
    let (_graph, store, id, claim, base) = claim_setup(&scratch);
    let target = store.join(&claim);
    let original = fs::read_to_string(&target).expect("read the temp claimed file");
    let marker = "PHASE4-DIRTY-MARKER";

    let mut events = open_claim_events(&base, &id, &claim);
    events.push(json!({"t": 0.4, "type": "type", "text": marker, "every": 0.01}));
    events.push(json!({"t": 0.6, "type": "key", "name": "Escape"}));
    let warned = script_tree(&scratch, "warned", &script(events), &store);

    assert_key(
        &warned,
        "code-editor",
        "the editor stays open after the first Escape on a dirty buffer",
    );
    assert_eq!(
        texts_under_key(&warned, "editor-state").join("").trim(),
        "dirty",
        "typing must mark the buffer dirty"
    );
    assert_text_contains(
        &warned,
        "unsaved",
        "the first Escape warns about unsaved changes",
    );
    assert_text_contains(
        &warned,
        "esc again",
        "the warning says a second Escape discards",
    );

    let mut events = open_claim_events(&base, &id, &claim);
    events.push(json!({"t": 0.4, "type": "type", "text": marker, "every": 0.01}));
    events.push(json!({"t": 0.6, "type": "key", "name": "Escape"}));
    events.push(json!({"t": 0.8, "type": "key", "name": "Escape"}));
    let discarded = script_tree(&scratch, "discarded", &script(events), &store);

    assert!(
        !has_key(&discarded, "code-editor"),
        "the second Escape on a dirty buffer must discard and close it\n{}",
        truncate(&discarded, 4000)
    );
    assert_eq!(
        fs::read_to_string(&target).expect("read the temp claimed file"),
        original,
        "discarding must not write the buffer to disk"
    );
}

#[test]
fn saving_writes_the_buffer_and_clears_dirty() {
    let scratch = Scratch::new("editor-save");
    let (_graph, store, id, claim, base) = claim_setup(&scratch);
    let target = store.join(&claim);
    let marker = "PHASE4-SAVED-MARKER";

    let mut events = open_claim_events(&base, &id, &claim);
    events.push(json!({"t": 0.4, "type": "type", "text": marker, "every": 0.01}));
    events.push(json!({"t": 0.6, "type": "key", "name": "s", "cmd": true}));
    let saved = script_tree(&scratch, "saved", &script(events), &store);

    let written = fs::read_to_string(&target).expect("read the temp claimed file");
    assert!(
        written.contains(marker),
        "cmd+s must write the edited buffer to disk; file is {written:?}"
    );
    assert_eq!(
        texts_under_key(&saved, "editor-state").join("").trim(),
        "saved",
        "saving clears the dirty marker"
    );
    assert_key(
        &saved,
        "code-editor",
        "saving keeps the editor open on the saved buffer",
    );
}

#[test]
fn quit_with_a_dirty_editor_warns_before_quitting() {
    let scratch = Scratch::new("editor-quit");
    let (_graph, store, id, claim, base) = claim_setup(&scratch);
    let marker = "PHASE4-QUIT-MARKER";

    let mut events = open_claim_events(&base, &id, &claim);
    events.push(json!({"t": 0.4, "type": "type", "text": marker, "every": 0.01}));
    events.push(json!({"t": 0.6, "quit_request": true}));
    let tree = script_tree(&scratch, "quit-warned", &script(events), &store);

    assert_key(
        &tree,
        "code-editor",
        "a quit request on a dirty buffer must be deferred, not exit",
    );
    assert_eq!(
        texts_under_key(&tree, "editor-state").join("").trim(),
        "dirty",
        "the buffer is still dirty after the deferred quit",
    );
    assert_text_contains(
        &tree,
        "unsaved",
        "the deferred quit warns about unsaved changes",
    );
    assert_text_contains(&tree, "again", "the warning asks for a second quit");
    assert_text_contains(&tree, "quit", "the warning mentions quitting");
}

#[test]
fn opening_another_file_while_dirty_is_refused() {
    let scratch = Scratch::new("editor-dirty-open");
    let (_graph, store, id, claim, base) = claim_setup(&scratch);
    let target = store.join(&claim);
    let original = fs::read_to_string(&target).expect("read the temp claimed file");

    let mut events = open_claim_events(&base, &id, &claim);
    events.push(json!({"t": 0.4, "type": "type", "text": "PHASE4-REFUSE-MARKER", "every": 0.01}));
    events.push(tap_at(0.6, &format!("claim-{claim}")));
    let tree = script_tree(&scratch, "dirty-open", &script(events), &store);

    assert_key(&tree, "code-editor", "the dirty editor stays open");
    assert_eq!(
        texts_under_key(&tree, "editor-state").join("").trim(),
        "dirty",
        "the buffer keeps its unsaved edits"
    );
    assert_text_contains(
        &tree,
        "unsaved changes",
        "opening another file while dirty is refused with the documented notice",
    );
    assert_eq!(
        fs::read_to_string(&target).expect("read the temp claimed file"),
        original,
        "the refused open must not write anything"
    );
}

#[test]
fn undo_returns_the_buffer_to_saved_and_clears_dirty() {
    let scratch = Scratch::new("editor-undo");
    let (_graph, store, id, claim, base) = claim_setup(&scratch);

    let mut events = open_claim_events(&base, &id, &claim);
    events.push(json!({"t": 0.4, "type": "type", "text": "PHASE4-UNDO-MARKER", "every": 0.01}));
    events.push(json!({"t": 0.6, "type": "key", "name": "z", "cmd": true}));
    let tree = script_tree(&scratch, "undone", &script(events), &store);

    assert_key(&tree, "code-editor", "undo keeps the editor open");
    assert_eq!(
        texts_under_key(&tree, "editor-state").join("").trim(),
        "saved",
        "undoing back to the saved baseline must clear the dirty marker"
    );
}

#[test]
fn saving_writes_the_exact_buffer_bytes() {
    let scratch = Scratch::new("editor-exact");
    let (_graph, store, id, claim, base) = claim_setup(&scratch);
    let target = store.join(&claim);
    let original = fs::read_to_string(&target).expect("read the temp claimed file");
    let marker = "PHASE4-EXACT-MARKER";

    let mut events = open_claim_events(&base, &id, &claim);
    events.push(json!({"t": 0.4, "type": "type", "text": marker, "every": 0.01}));
    events.push(json!({"t": 0.6, "type": "key", "name": "s", "cmd": true}));
    let tree = script_tree(&scratch, "exact", &script(events), &store);

    assert_eq!(
        fs::read_to_string(&target).expect("read the temp claimed file"),
        format!("{original}{marker}"),
        "save must write the buffer text unchanged (the marker is appended at the caret)"
    );
    assert_eq!(
        texts_under_key(&tree, "editor-state").join("").trim(),
        "saved"
    );
}

/// A known defect: the docs say a successful save immediately reloads the
/// store, but `editor_pane::save` never calls `request_reload`, so a saved
/// claimed file does not turn into a `drift` badge until the user reloads.
#[test]
fn saving_a_claimed_file_reloads_the_store_and_shows_drift() {
    let scratch = Scratch::new("editor-save-reload");
    let (_graph, store, id, claim, base) = claim_setup(&scratch);

    let mut events = open_claim_events(&base, &id, &claim);
    events.push(json!({"t": 0.4, "type": "type", "text": "PHASE4-DRIFT-MARKER", "every": 0.01}));
    events.push(json!({"t": 0.6, "type": "key", "name": "s", "cmd": true}));
    let tree = script_tree(&scratch, "save-reload", &script(events), &store);

    let claims_text = texts_under_key(&tree, "inspector-claims").join("");
    assert!(
        claims_text.contains("drift"),
        "saving a claimed file must reload the store so its claim shows drift\nclaims text: {claims_text:?}"
    );
}

#[test]
fn escape_closes_a_clean_editor() {
    let scratch = Scratch::new("editor-escape");
    let (_graph, store, id, claim, base) = claim_setup(&scratch);

    let mut events = open_claim_events(&base, &id, &claim);
    events.push(json!({"t": 0.5, "type": "key", "name": "Escape"}));
    let tree = script_tree(&scratch, "escaped", &script(events), &store);

    assert!(
        !has_key(&tree, "code-editor"),
        "Escape on a clean buffer closes the editor"
    );
    assert_key(&tree, "graph-canvas", "the graph is back after closing");
}

#[test]
fn rationale_edit_opens_the_rationale_file() {
    let scratch = Scratch::new("editor-rationale");
    let store = temp_store(&scratch);
    let graph = fixture_graph();
    let base = tree_for(&scratch, "base.json", &store);
    let id = pick_visible(&graph, &base, "a visible node with a rationale", |node| {
        node.rationale.is_some()
    });
    let pointer = graph.nodes[&id]
        .rationale
        .clone()
        .expect("picked node has a rationale pointer");
    let prose =
        fs::read_to_string(store.join(".deccy").join(&pointer)).expect("read the temp rationale");
    let word = longest_word(&prose);

    let tree = script_tree(
        &scratch,
        "rationale-editor",
        &with_close(
            &base,
            vec![
                tap_at(0.1, &format!("card-{id}")),
                tap_at(0.3, "inspector-tab-rationale"),
                tap_at(0.5, "edit-rationale"),
            ],
        ),
        &store,
    );

    assert_key(&tree, "code-editor", "the built-in editor");
    assert!(
        texts_under_key(&tree, "editor-path")
            .join("")
            .contains(pointer.rsplit('/').next().unwrap_or(&pointer)),
        "the editor header must name the rationale file {pointer:?}"
    );
    assert_text_contains(
        &tree,
        &word,
        "the editor shows the rationale file's content",
    );
}

// ---------------------------------------------------------------------------
// 5. Search selection consistency (no rail)
// ---------------------------------------------------------------------------

#[test]
fn search_filters_the_graph_and_enter_selects_a_match() {
    let scratch = Scratch::new("search-graph");
    let store = Path::new(FIXTURE_STORE);
    let graph = fixture_graph();

    let events = vec![
        json!({"t": 0.1, "type": "key", "name": "/"}),
        json!({"t": 0.2, "type": "type", "text": "objective", "every": 0.01}),
        json!({"t": 0.4, "type": "key", "name": "Enter"}),
    ];
    let tree = script_tree(&scratch, "searched", &script(events), store);

    assert_key(&tree, "inspector-details", "Enter selects a matching card");
    let details = texts_under_key(&tree, "inspector-details").join("\n");
    let selected = graph
        .nodes
        .keys()
        .find(|id| details.contains(id.as_str()))
        .unwrap_or_else(|| {
            panic!(
                "Enter must select a matching card and show its id in the inspector
{details}"
            )
        });
    let node = &graph.nodes[selected];
    let query = "objective";
    let matches = selected.to_lowercase().contains(query)
        || node.record.title.to_lowercase().contains(query)
        || node.record.kind_type.to_lowercase().contains(query)
        || node
            .claims
            .keys()
            .any(|path| path.to_lowercase().contains(query));
    assert!(
        matches,
        "Enter selected {selected:?} ({:?}), which does not match the search query",
        node.record.title
    );
    assert!(
        card_ids(&tree).contains(selected),
        "the selected match {selected:?} must be a rendered graph card"
    );
}

// ---------------------------------------------------------------------------
// Containment and inspector/menu affordances
// ---------------------------------------------------------------------------

/// Rewrite one claim path (keeping its digest) in the temp node record.
fn rename_claim(store: &Path, id: &str, from: &str, to: &str) {
    let node_path = store.join(".deccy/nodes").join(format!("{id}.json"));
    let mut record: Value =
        serde_json::from_str(&fs::read_to_string(&node_path).expect("read temp node record"))
            .expect("temp node record is JSON");
    let claims = record["claims"]
        .as_object_mut()
        .expect("node record has a claims object");
    let digest = claims.remove(from).expect("the old claim is present");
    claims.insert(to.to_string(), digest);
    fs::write(
        &node_path,
        serde_json::to_string_pretty(&record).expect("encode node record"),
    )
    .expect("write temp node record");
}

#[test]
fn an_escaping_claim_path_is_refused_instead_of_opened() {
    let scratch = Scratch::new("claim-escape");
    let (_graph, store, id, claim, base) = claim_setup(&scratch);
    let escape = "../phase4-escape.md";
    rename_claim(&store, &id, &claim, escape);

    let tree = script_tree(
        &scratch,
        "claim-escape",
        &with_close(
            &base,
            vec![
                tap_at(0.1, &format!("card-{id}")),
                tap_at(0.3, &format!("claim-{escape}")),
            ],
        ),
        &store,
    );

    assert!(
        !has_key(&tree, "code-editor"),
        "a claim escaping the store root must not open in the editor\ntree:\n{}",
        truncate(&tree, 4000)
    );
    assert_text_contains(&tree, "escapes", "the refusal names the escape");
    assert_text_contains(&tree, "claim", "the refusal names the claim path");
}

#[test]
fn card_context_menu_opens_the_claimed_file() {
    let scratch = Scratch::new("card-menu-claim");
    let (_graph, store, id, claim, base) = claim_setup(&scratch);

    let tree = script_tree(
        &scratch,
        "card-menu-claim",
        &with_close(
            &base,
            vec![
                tap_at(0.1, &format!("card-{id}")),
                json!({"t": 0.2, "type": "secondary-click", "key": format!("card-{id}")}),
                tap_at(0.3, "card-menu-open-claims"),
            ],
        ),
        &store,
    );

    assert_key(&tree, "code-editor", "the card menu opens a claimed file");
    assert!(
        texts_under_key(&tree, "editor-path")
            .join("")
            .contains(&claim),
        "the editor must show the claimed file, not another one\npath: {:?}",
        texts_under_key(&tree, "editor-path")
    );
}

#[test]
fn claim_context_menu_opens_the_same_claimed_file() {
    let scratch = Scratch::new("claim-menu");
    let (_graph, store, id, claim, base) = claim_setup(&scratch);

    let tree = script_tree(
        &scratch,
        "claim-menu",
        &with_close(
            &base,
            vec![
                tap_at(0.1, &format!("card-{id}")),
                json!({"t": 0.2, "type": "secondary-click", "key": format!("claim-{claim}")}),
                tap_at(0.3, "claim-menu-open"),
            ],
        ),
        &store,
    );

    assert_key(&tree, "code-editor", "the claim menu opens the file");
    assert!(
        texts_under_key(&tree, "editor-path")
            .join("")
            .contains(&claim),
        "the claim menu must open the right-clicked claim\npath: {:?}",
        texts_under_key(&tree, "editor-path")
    );
}

#[test]
fn settings_modal_opens_the_settings_file_in_the_editor() {
    let scratch = Scratch::new("settings-open");
    let store = temp_store(&scratch);

    let tree = script_tree(
        &scratch,
        "settings-open",
        &script(vec![
            json!({"t": 0.1, "type": "key", "name": ",", "cmd": true}),
            tap_at(0.3, "open-settings-json"),
        ]),
        &store,
    );

    assert_key(&tree, "code-editor", "open settings.json opens the editor");
    assert!(
        texts_under_key(&tree, "editor-path")
            .join("")
            .contains("settings.json"),
        "the editor must open `.deccy/settings.json`\npath: {:?}",
        texts_under_key(&tree, "editor-path")
    );
}

#[test]
fn card_context_menu_opens_the_rationale_file() {
    let scratch = Scratch::new("card-menu-rationale");
    let store = Path::new(FIXTURE_STORE);
    let graph = fixture_graph();
    let base = tree_for(&scratch, "base.json", store);
    let id = pick_visible(&graph, &base, "a visible node with a rationale", |node| {
        node.rationale.is_some()
    });
    let pointer = graph.nodes[&id]
        .rationale
        .clone()
        .expect("picked node has a rationale pointer");

    let tree = script_tree(
        &scratch,
        "card-menu-rationale",
        &with_close(
            &base,
            vec![
                tap_at(0.1, &format!("card-{id}")),
                json!({"t": 0.2, "type": "secondary-click", "key": format!("card-{id}")}),
                tap_at(0.3, "card-menu-open-rationale"),
            ],
        ),
        store,
    );

    assert_key(
        &tree,
        "code-editor",
        "the card menu opens the rationale file",
    );
    assert!(
        texts_under_key(&tree, "editor-path")
            .join("")
            .contains(pointer.rsplit('/').next().unwrap_or(&pointer)),
        "the editor must show the node's rationale file\npath: {:?}",
        texts_under_key(&tree, "editor-path")
    );
}

#[test]
fn a_claim_symlink_cannot_escape_the_store_root() {
    use std::os::unix::fs::symlink;

    let scratch = Scratch::new("claim-symlink");
    let (_graph, store, id, claim, base) = claim_setup(&scratch);
    let outside = scratch.file("outside");
    fs::create_dir_all(&outside).expect("create the outside directory");
    fs::write(outside.join("secret.md"), "PHASE4-SYMLINK-SECRET\n")
        .expect("write the outside file");
    symlink(&outside, store.join("linkdir")).expect("link a directory into the store");
    rename_claim(&store, &id, &claim, "linkdir/secret.md");

    let tree = script_tree(
        &scratch,
        "claim-symlink",
        &with_close(
            &base,
            vec![
                tap_at(0.1, &format!("card-{id}")),
                tap_at(0.3, "claim-linkdir/secret.md"),
            ],
        ),
        &store,
    );

    assert!(
        !has_key(&tree, "code-editor"),
        "a claim reaching outside the store through a symlink must not open"
    );
    assert_text_absent(
        &tree,
        "PHASE4-SYMLINK-SECRET",
        "the outside file's content must not be shown",
    );
}
