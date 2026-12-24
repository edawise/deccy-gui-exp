//! Stage 6 docs acceptance checks: static, std-only assertions that README and
//! `docs/*.md` describe the redesigned full-width Rune UI.
//!
//! These checks are intentionally about clear, user-visible product claims:
//! the toggleable history overlay and its replay controls, accumulated diff
//! cards, the shared VCS graph and overlay slot, canonical toolbar/menu homes,
//! plain text status labels, and retired controls that must no longer be
//! described as active.

use std::fs;
use std::path::PathBuf;

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn read(relative: &str) -> String {
    let path = root().join(relative);
    fs::read_to_string(&path).unwrap_or_else(|error| panic!("read {}: {error}", path.display()))
}

fn contains_ci(haystack: &str, needle: &str) -> bool {
    haystack.to_lowercase().contains(&needle.to_lowercase())
}

fn assert_contains_ci(doc: &str, text: &str, needle: &str, why: &str) {
    assert!(
        contains_ci(text, needle),
        "{doc}: expected {why}; missing {needle:?}"
    );
}

fn assert_any_ci(doc: &str, text: &str, needles: &[&str], why: &str) {
    let lower = text.to_lowercase();
    assert!(
        needles
            .iter()
            .any(|needle| lower.contains(&needle.to_lowercase())),
        "{doc}: expected {why}; wanted one of {needles:?}"
    );
}

fn is_word_char(character: char) -> bool {
    character.is_ascii_alphanumeric() || character == '_'
}

/// Byte-independent occurrences (character indices) of a case-insensitive
/// needle. Alphabetic/underscore needles honour simple word boundaries so
/// `follow` does not match `follows` and `layer` does not match `overlay`.
fn occurrences(text: &str, needle: &str) -> Vec<usize> {
    let chars: Vec<char> = text.to_lowercase().chars().collect();
    let needle_chars: Vec<char> = needle.to_lowercase().chars().collect();
    if needle_chars.is_empty() || needle_chars.len() > chars.len() {
        return Vec::new();
    }
    let word = needle_chars
        .iter()
        .all(|character| character.is_ascii_alphanumeric() || *character == '_');
    let mut found = Vec::new();
    for index in 0..=chars.len() - needle_chars.len() {
        if chars[index..index + needle_chars.len()] != needle_chars[..] {
            continue;
        }
        if word {
            if index > 0 && is_word_char(chars[index - 1]) {
                continue;
            }
            let after = index + needle_chars.len();
            if after < chars.len() && is_word_char(chars[after]) {
                continue;
            }
        }
        found.push(index);
    }
    found
}

fn context_chars(text: &str, at: usize, len: usize, radius: usize) -> String {
    let chars: Vec<char> = text.to_lowercase().chars().collect();
    let from = at.saturating_sub(radius);
    let to = (at + len + radius).min(chars.len());
    let window: String = chars[from..to].iter().collect();
    format!(" {} ", window)
}

fn has_removal_context(window: &str) -> bool {
    const MARKERS: &[&str] = &[
        " no ",
        " not ",
        " never ",
        " without ",
        " instead of",
        " rather than",
        " replaces ",
        " replace ",
        " replace ",
        " replaced ",
        " remove ",
        " remove ",
        " removes ",
        " removed:",
        " removed.",
        " removed;",
        " removed,",
        " removed —",
        " is removed",
        " are removed",
        " was removed",
        " were removed",
        " has been removed",
        " have been removed",
        " been removed",
        " retired",
        " gone",
        " no longer",
        " eliminated",
        " dropped",
        " old ",
    ];
    MARKERS.iter().any(|marker| window.contains(marker))
}

/// Assert a retired control/claim is never described as active. Negative
/// mentions ("no left rail", "left pane was removed", "replaces the old …")
/// are tolerated so docs can explain what changed.
fn assert_no_active_phrase(doc: &str, text: &str, phrase: &str) {
    let len = phrase.chars().count();
    for at in occurrences(text, phrase) {
        let window = context_chars(text, at, len, 45);
        assert!(
            has_removal_context(&window),
            "{doc}: retired claim {phrase:?} must not be described as active; context: {window:?}"
        );
    }
}

/// Assert `text` mentions at least one of the legacy terms near removal words.
fn assert_removed_mention(doc: &str, text: &str, terms: &[&str], why: &str) {
    const REMOVAL: &[&str] = &[
        "removed",
        "remove",
        "gone",
        "no longer",
        "retired",
        "dropped",
        "eliminated",
        "replaced",
        "replaces",
        "not present",
        "absent",
        "without",
        "never",
        "no ",
    ];
    for term in terms {
        let len = term.chars().count();
        for at in occurrences(text, term) {
            let window = context_chars(text, at, len, 160);
            if REMOVAL.iter().any(|word| window.contains(word)) {
                return;
            }
        }
    }
    panic!(
        "{doc}: expected {why}; none of {terms:?} appeared in a removed/gone context"
    );
}

fn assert_no_key_table_row(doc: &str, text: &str, key: &str) {
    for line in text.lines() {
        let looks_like_row = line.contains(&format!("| `{key}` |"))
            || line.contains(&format!("| `{key}`/`"));
        if !looks_like_row {
            continue;
        }
        let lower = line.to_lowercase();
        let removed = ["removed", "gone", "no longer", "retired", "legacy"]
            .iter()
            .any(|word| lower.contains(word));
        assert!(
            removed,
            "{doc}: {key:?} shortcut row must be removed (or explicitly marked gone): {line:?}"
        );
    }
}

fn all_docs() -> Vec<(String, String)> {
    let mut documents = vec![("README.md".to_string(), read("README.md"))];
    let docs = root().join("docs");
    let mut names: Vec<String> = fs::read_dir(&docs)
        .unwrap_or_else(|error| panic!("read {}: {error}", docs.display()))
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "md"))
        .map(|path| {
            path.strip_prefix(root())
                .expect("document under repository root")
                .display()
                .to_string()
        })
        .collect();
    names.sort();
    for relative in names {
        documents.push((relative.clone(), read(&relative)));
    }
    documents
}

// ---------------------------------------------------------------------------
// 1. README
// ---------------------------------------------------------------------------

#[test]
fn readme_describes_the_current_redesigned_ui() {
    let doc = "README.md";
    let text = read(doc);

    assert_any_ci(
        doc,
        &text,
        &["full-width", "full width", "fills the window"],
        "the graph fills the window without a left rail",
    );
    assert_contains_ci(doc, &text, "history overlay", "the toggleable history overlay");
    assert_any_ci(
        doc,
        &text,
        &["overlay slot", "left overlay", "shared overlay", "floats over"],
        "the history/Compare/conflict overlay slot over the graph",
    );
    assert_any_ci(
        doc,
        &text,
        &["vcs graph", "vcs history graph", "revision graph"],
        "the shared VCS history graph",
    );
    assert_any_ci(
        doc,
        &text,
        &["branch head", "branch heads"],
        "branch selection at branch heads",
    );
    assert_contains_ci(doc, &text, "replay", "replay focus control");
    assert_any_ci(doc, &text, &["slider", "handle"], "a replay slider/handle per selected branch");
    assert_contains_ci(doc, &text, "accumulated", "accumulated diff across selected branches");
    assert_any_ci(
        doc,
        &text,
        &["selected branch", "selected branches"],
        "selected branches contributing to the accumulated diff",
    );
    assert_any_ci(
        doc,
        &text,
        &["normal view", "normal graph", "working view", "outside compare"],
        "added/removed/changed cards visible in the normal view",
    );
    for word in ["added", "removed", "changed", "cards"] {
        assert_contains_ci(doc, &text, word, "accumulated diff card marks in normal view");
    }
    assert_contains_ci(doc, &text, "compare", "explicit Compare tool");
    assert_any_ci(
        doc,
        &text,
        &["shared vcs", "shared revision graph", "same vcs graph", "shares the vcs graph", "vcs graph"],
        "Compare sharing the VCS graph",
    );
    assert_contains_ci(doc, &text, "right inspector", "right inspector rail");
    for word in ["drawer", "terminal", "agent", "editor", "toolbar", "actions", "filters", "settings"] {
        assert_contains_ci(doc, &text, word, "current UI surface/control home");
    }
    assert_contains_ci(doc, &text, "conflicts", "conflict mode");
    assert_any_ci(
        doc,
        &text,
        &["return to working tree", "return-to-working-tree"],
        "return to working tree from read-only history/diff",
    );

    // Stale claims that describe retired chrome as current.
    for phrase in [
        "persistent history panel",
        "persistent, collapsible history panel",
        "layers cached per-change diffs",
        "chooses branches and revision cursors",
        "node versions as stacks",
        "version stacks",
        "left pane",
        "left rail",
        "node rail",
        "node panel",
        "history panel",
    ] {
        assert_no_active_phrase(doc, &text, phrase);
    }
}

// ---------------------------------------------------------------------------
// 2. docs/interface-and-graph.md
// ---------------------------------------------------------------------------

#[test]
fn interface_doc_reflects_full_width_graph_overlay_and_canonical_toolbar() {
    let doc = "docs/interface-and-graph.md";
    let text = read(doc);

    assert_any_ci(
        doc,
        &text,
        &["full-width graph", "full-width canvas", "graph fills", "graph takes the full width"],
        "the full-width graph with no left rail/node panel",
    );
    assert_contains_ci(doc, &text, "history overlay", "the history overlay region");
    assert_any_ci(
        doc,
        &text,
        &["overlay slot", "left overlay", "shared overlay", "floats over"],
        "the shared left overlay slot over the graph",
    );
    assert_any_ci(
        doc,
        &text,
        &["vcs graph", "vcs history graph", "revision graph", "history graph"],
        "the shared VCS history graph",
    );
    assert_contains_ci(doc, &text, "right inspector", "right inspector rail");
    assert_contains_ci(doc, &text, "toolbar", "toolbar control home");
    for word in ["history", "diff", "conflicts", "actions", "filters", "settings", "reload", "search"] {
        assert_contains_ci(doc, &text, word, "canonical toolbar control");
    }
    // The filters popover owns only spotlight filters; layout toggles live in Settings.
    for word in ["stale", "drift", "problems"] {
        assert_contains_ci(doc, &text, word, "spotlight filters semantics");
    }
    // The canvas legend is a quiet colour key, not a count panel.
    assert_any_ci(
        doc,
        &text,
        &["colour key", "color key", "quiet key"],
        "the diff legend as a quiet colour key",
    );
    for word in ["added", "changed", "removed"] {
        assert_contains_ci(doc, &text, word, "colour key labels");
    }

    for phrase in [
        "left rail",
        "node rail",
        "node panel",
        "left pane",
        "shown only while a node is selected",
        "shown **only while a node is selected**",
        "store actions + `diff`",
        "`actions` dropdown (store actions + `diff`",
        "below `diff`",
        "legend counts",
        "`+N added`",
        "`~N changed`",
        "`−N removed`",
        "history panel",
    ] {
        assert_no_active_phrase(doc, &text, phrase);
    }
}

// ---------------------------------------------------------------------------
// 3. docs/history-view.md
// ---------------------------------------------------------------------------

#[test]
fn history_doc_describes_overlay_branch_heads_replay_and_accumulated_diff() {
    let doc = "docs/history-view.md";
    let text = read(doc);

    assert_contains_ci(doc, &text, "history overlay", "the history overlay");
    assert_contains_ci(doc, &text, "`h`", "the h shortcut toggling the overlay");
    assert_any_ci(
        doc,
        &text,
        &["overlay slot", "left overlay", "floats over", "overlay"],
        "the non-modal overlay over the graph",
    );
    assert_any_ci(
        doc,
        &text,
        &["vcs graph", "vcs history graph", "revision graph"],
        "the shared VCS history graph",
    );
    assert_any_ci(doc, &text, &["lane", "lanes"], "VCS graph lanes");
    assert_contains_ci(doc, &text, "branch head", "branch heads on revision rows");
    assert_contains_ci(doc, &text, "replay", "replay focus controls");
    assert_any_ci(doc, &text, &["slider", "handle"], "a replay slider/handle per selected branch");
    assert_contains_ci(doc, &text, "focus handle", "one focus handle per selected branch");
    assert_any_ci(
        doc,
        &text,
        &["base marker", "base markers", "set base", "reset base", "base override"],
        "range base markers with base override/reset",
    );
    assert_contains_ci(doc, &text, "accumulated", "accumulated diff over all selected branches");
    assert_any_ci(
        doc,
        &text,
        &["selected branch", "selected branches"],
        "selected branches in the accumulated diff",
    );
    assert_any_ci(
        doc,
        &text,
        &["normal view", "normal graph", "outside compare"],
        "added/removed/changed cards visible in the normal view",
    );
    for word in ["added", "removed", "changed", "cards"] {
        assert_contains_ci(doc, &text, word, "accumulated diff marks/cards");
    }
    assert_contains_ci(doc, &text, "read-only", "read-only historical scope");
    assert_contains_ci(doc, &text, "return to working tree", "return to working tree action");
    assert_contains_ci(doc, &text, "`[`", "previous replay shortcut");
    assert_contains_ci(doc, &text, "`]`", "next replay shortcut");
    assert_contains_ci(doc, &text, "compare", "Compare stays explicit A/B tool");

    // Retired history panel controls must be named as gone, never active.
    assert_removed_mention(doc, &text, &["`b`"], "the b branch-picker shortcut is gone");
    assert_removed_mention(doc, &text, &["follow"], "the follow toggle is gone");
    assert_removed_mention(doc, &text, &["layer", "layers"], "the layers toggle is gone");
    assert_removed_mention(
        doc,
        &text,
        &["origin", "origins", "provenance"],
        "the origins/provenance toggle is gone",
    );

    for phrase in [
        "branch picker",
        "follow",
        "layers",
        "layer",
        "origin",
        "origins",
        "anchor",
        "branch filter",
        "versions rail",
        "versions rail",
        "left pane",
        "history panel",
        "with follow enabled",
        "with follow off",
        "toggle layer display",
        "origin/provenance display",
    ] {
        assert_no_active_phrase(doc, &text, phrase);
    }
}

// ---------------------------------------------------------------------------
// 4. docs/diff-view.md
// ---------------------------------------------------------------------------

#[test]
fn diff_doc_describes_compare_overlay_shared_graph_and_revision_basis() {
    let doc = "docs/diff-view.md";
    let text = read(doc);

    assert_contains_ci(doc, &text, "compare", "Compare as the explicit A/B tool");
    assert_any_ci(
        doc,
        &text,
        &["overlay slot", "left overlay", "shared overlay", "floats over"],
        "Compare in the shared left overlay slot",
    );
    assert_contains_ci(doc, &text, "shared", "Compare sharing the VCS graph component");
    assert_any_ci(
        doc,
        &text,
        &["vcs graph", "revision graph", "history graph", "vcs history graph"],
        "Compare using the shared VCS history graph",
    );
    for word in [
        "from",
        "to",
        "swap",
        "refresh",
        "close",
        "changelist",
        "text",
        "revision basis",
        "read-only",
        "added",
        "removed",
        "changed",
    ] {
        assert_contains_ci(doc, &text, word, "Compare side/changelist/text/revision-basis behaviour");
    }
    assert_any_ci(
        doc,
        &text,
        &["colour key", "color key", "quiet key"],
        "the graph legend as a quiet colour key",
    );

    for phrase in [
        "left pane",
        "left rail",
        "node rail",
        "node panel",
        "history panel",
        "actions` menu's `conflicts",
        "actions` dropdown's `diff`",
        "actions` dropdown's `diff",
        "`conflicts (N)`",
        "the two toggle rows remain",
        "below `diff`",
        "legend counts",
        "`+N added`",
        "`~N changed`",
        "`−N removed`",
        "diff chip",
    ] {
        assert_no_active_phrase(doc, &text, phrase);
    }
}

// ---------------------------------------------------------------------------
// 5. docs/shortcuts.md
// ---------------------------------------------------------------------------

#[test]
fn shortcuts_doc_lists_new_controls_and_removes_legacy_history_keys() {
    let doc = "docs/shortcuts.md";
    let text = read(doc);

    assert_contains_ci(doc, &text, "history overlay", "the history overlay shortcut section");
    assert_contains_ci(doc, &text, "`h`", "h toggling the history overlay");
    assert_contains_ci(doc, &text, "replay", "replay focus shortcuts");
    assert_contains_ci(doc, &text, "`[`", "previous replay focus key");
    assert_contains_ci(doc, &text, "`]`", "next replay focus key");
    for key in [
        "`d`", "`c`", "`f`", "`j`", "`k`", "`/`", "`r`", "`v`", "`Enter`", "`Esc`",
    ] {
        assert_contains_ci(doc, &text, key, "current graph shortcut");
    }

    for phrase in [
        "left pane",
        "left rail",
        "actions` menu's `conflicts",
        "actions menu's `conflicts",
        "`conflicts (N)` Actions Row",
        "`conflicts (N)` row",
        "actions row is always present",
        "toggle the branch picker",
        "toggle the branch picker/search",
        "toggle layer markers",
        "toggle origin/provenance markers",
        "history lens",
    ] {
        assert_no_active_phrase(doc, &text, phrase);
    }
    for key in ["b", "l", "o"] {
        assert_no_key_table_row(doc, &text, key);
    }
}

// ---------------------------------------------------------------------------
// 6. Other docs: focused claims
// ---------------------------------------------------------------------------

#[test]
fn inspector_doc_uses_overlay_and_canonical_actions() {
    let doc = "docs/inspector-and-actions.md";
    let text = read(doc);

    assert_contains_ci(doc, &text, "overlay", "overlay slot for Compare/Conflicts");
    assert_contains_ci(doc, &text, "actions", "deccy actions menu");
    assert_contains_ci(doc, &text, "toolbar", "toolbar home for Compare/Conflicts toggles");
    assert_contains_ci(doc, &text, "right", "right inspector rail");

    for phrase in [
        "left pane",
        "left rail",
        "shown only while a node is selected",
        "diff and conflict toggles live in the top bar's `actions` dropdown",
        "toggle itself is in the top bar's `actions` dropdown",
        "the two toggle rows remain",
        "`conflicts (N)`",
        "actions` dropdown's `diff`",
        "diff chip",
        "warning badges",
        "badges",
        "history panel",
    ] {
        assert_no_active_phrase(doc, &text, phrase);
    }
}

#[test]
fn conflicts_doc_uses_shared_overlay_slot() {
    let doc = "docs/conflicts.md";
    let text = read(doc);

    assert_contains_ci(doc, &text, "overlay", "conflict list in the shared overlay slot");
    assert_any_ci(
        doc,
        &text,
        &["overlay slot", "left overlay", "shared overlay", "floats over"],
        "the shared left overlay slot",
    );
    assert_contains_ci(doc, &text, "`c`", "c toggling conflict mode");
    assert_contains_ci(doc, &text, "toolbar", "toolbar conflicts trigger");
    assert_contains_ci(doc, &text, "mutually exclusive", "Compare/diff and conflict mode exclusivity");

    for phrase in [
        "left pane",
        "left rail",
        "history panel",
        "`conflicts (N)`",
        "or the actions row",
        "actions row",
    ] {
        assert_no_active_phrase(doc, &text, phrase);
    }
}

#[test]
fn configuration_doc_keeps_layout_toggles_in_settings_and_plain_card_text() {
    let doc = "docs/configuration.md";
    let text = read(doc);

    assert_contains_ci(doc, &text, "settings", "settings dialog");
    assert_contains_ci(doc, &text, "hide connectors", "hide connectors settings toggle");
    assert_any_ci(
        doc,
        &text,
        &["group by type", "group nodes by type"],
        "grouping settings toggle",
    );
    assert_contains_ci(doc, &text, "nodeColors", "nodeColors settings key");

    // Cards no longer show kind glyphs or warning chips: their warnings are
    // plain text in the inspector status strip and hover popover.
    for phrase in [
        "warning chips",
        "glyph, short ID, and warning chips",
        "warning badges",
        "pill badges",
        "badges",
    ] {
        assert_no_active_phrase(doc, &text, phrase);
    }
}

#[test]
fn getting_started_doc_matches_actions_menu_behaviour() {
    let doc = "docs/getting-started.md";
    let text = read(doc);

    assert_contains_ci(doc, &text, "actions", "the actions menu for CLI actions");
    for phrase in [
        "All CLI action buttons in the `Details` tab are disabled",
        "Both the `actions` dropdown and the bottom feedback bar display",
        "deccy binary not found; set DECCY_BIN",
        "left rail",
        "left pane",
        "history panel",
    ] {
        assert_no_active_phrase(doc, &text, phrase);
    }
}

#[test]
fn retired_chrome_claims_are_absent_from_all_readme_and_docs() {
    let documents = all_docs();
    assert!(
        documents.len() >= 10,
        "expected README plus docs/*.md, found {}",
        documents.len()
    );
    const RETIRED: &[&str] = &[
        "left rail",
        "node rail",
        "node panel",
        "node list",
        "left pane",
        "persistent history panel",
        "persistent, collapsible history panel",
        "history panel",
        "history lens",
        "version stacks",
        "`actions` menu's `conflicts",
        "`actions` menu's `diff",
        "`actions` dropdown's `diff",
        "`conflicts (N)`",
        "below `diff`",
        "the two toggle rows remain",
        "store actions + `diff`",
        "actions row",
        "diff chip",
        "warning badges",
        "warning chips",
        "visible badge",
        "legend counts",
        "`+N added`",
        "`~N changed`",
        "`−N removed`",
        "toggle the branch picker",
        "toggle layer markers",
        "toggle origin/provenance markers",
        "with follow enabled",
        "with follow off",
    ];
    for (doc, text) in &documents {
        for phrase in RETIRED {
            assert_no_active_phrase(doc, text, phrase);
        }
    }
}

// ---------------------------------------------------------------------------
// 7. Stage 6 judge: doc claims must match the shipped Rune implementation.
// ---------------------------------------------------------------------------

/// Slice between two literal markers in a source file.
fn between<'a>(source: &'a str, start: &str, end: &str) -> &'a str {
    let start_at = source
        .find(start)
        .unwrap_or_else(|| panic!("missing marker {start:?}"));
    let after = start_at + start.len();
    let end_rel = source[after..]
        .find(end)
        .unwrap_or_else(|| panic!("missing end marker {end:?} after {start:?}"));
    &source[after..after + end_rel]
}

#[test]
fn docs_do_not_claim_unpainted_card_borders_ghost_label_or_edge_colors() {
    let interface = read("docs/interface-and-graph.md");
    let diff = read("docs/diff-view.md");
    let centre = read("src/ui/centre.rs");
    let theme = read("src/ui/theme.rs");

    // Stale/drift warning border: docs describe it unless the canvas paints it.
    let paints_warning_border = centre.contains("bad.stale") || centre.contains("bad.drift");
    if !paints_warning_border {
        assert!(
            !interface.contains("Stale or Drift Warning"),
            "docs/interface-and-graph.md claims a stale/drift warning border that centre.rs does not paint"
        );
        assert!(
            !interface.contains("warning-amber border"),
            "docs/interface-and-graph.md claims warning-amber borders that centre.rs does not paint"
        );
        assert!(
            !diff.contains("stale/drift card border"),
            "docs/diff-view.md claims a stale/drift card border that centre.rs does not paint"
        );
    }

    // Hover border.
    let paints_hover_border = centre.contains("hover_border")
        || centre.contains("hover.border")
        || centre.contains("card_hover_border");
    if !paints_hover_border {
        assert!(
            !interface.contains("**Hover**: `1px` accent-blue border"),
            "docs/interface-and-graph.md claims a hover card border that centre.rs does not paint"
        );
    }

    // Search-match border/ring (search currently only changes opacity).
    let card_memo_call = between(&centre, "world = world.child(card_memo(", "));");
    let paints_search_ring = card_memo_call.contains("matches")
        || centre.contains("SEARCH_BORDER")
        || centre.contains("match_border");
    if !paints_search_ring {
        assert!(
            !interface.contains("Selected or Search Match"),
            "docs/interface-and-graph.md groups Search Match with the selected card border; centre.rs has no search border"
        );
        assert!(
            !interface.contains("Every matching card receives a `2px` accent-blue border"),
            "docs/interface-and-graph.md claims search matches get a border; centre.rs only dims non-matches"
        );
        assert!(
            !diff.contains("selection or search ring"),
            "docs/diff-view.md claims a search ring wins over the diff ring/tint; centre.rs has no search ring"
        );
    }

    // Selected border width: source uses SELECTED_BORDER (1.5px currently).
    let selected_2px = centre.contains("SELECTED_BORDER: f32 = 2.0")
        || centre.contains("SELECTED_BORDER: f32 = 2.0;");
    if !selected_2px {
        assert!(
            !interface.contains("**Selected or Search Match**: `2px` accent-blue border"),
            "docs/interface-and-graph.md says the selected border is 2px but centre.rs SELECTED_BORDER is not 2.0"
        );
    }

    // Ghost label: source renders "missing node".
    if centre.contains("\"missing node\"") {
        assert!(
            !interface.contains("label `missing`"),
            "docs/interface-and-graph.md says the ghost label is `missing`; centre.rs paints `missing node`"
        );
        assert!(
            !interface.contains("outline + `missing`"),
            "docs/interface-and-graph.md says ghost title is `missing`; centre.rs paints `missing node`"
        );
        assert!(
            !diff.contains("outline + `missing`"),
            "docs/diff-view.md says ghost title is `missing`; centre.rs paints `missing node`"
        );
    }

    // Edge colour hex claims must exist in the theme/centre source.
    let paint_code = format!("{}{}", theme.to_lowercase(), centre.to_lowercase());
    for hex in ["#64748b", "#94a3b8"] {
        if !paint_code.contains(hex) {
            assert!(
                !interface.to_lowercase().contains(hex),
                "docs/interface-and-graph.md cites edge colour {hex} that theme.rs/centre.rs do not use"
            );
        }
    }
}

#[test]
fn hover_popover_docs_match_implemented_fields() {
    let interface = read("docs/interface-and-graph.md");
    let shortcuts = read("docs/shortcuts.md");
    let overlays = read("src/ui/overlays.rs");
    let hover = between(&overlays, "fn hover_card", "fn context_menu");
    if !hover.contains("finding") {
        assert!(
            !interface.contains("Finding count and up to 3"),
            "docs/interface-and-graph.md claims finding lines in the hover popover; overlays::hover_card has none"
        );
        assert!(
            !shortcuts.contains("warnings and findings"),
            "docs/shortcuts.md claims findings in the hover popover; overlays::hover_card has none"
        );
    }
    if !hover.contains("kind_type") {
        assert!(
            !interface.contains("`<kind> · <type>` header"),
            "docs/interface-and-graph.md claims a `<kind> · <type>` hover header; overlays::hover_card shows short id + kind only"
        );
        assert!(
            !shortcuts.contains("(kind/type"),
            "docs/shortcuts.md claims kind/type in the hover popover; overlays::hover_card has no type"
        );
    }
}

#[test]
fn diff_doc_selected_row_matches_implementation() {
    let diff = read("docs/diff-view.md");
    let diff_pane = read("src/ui/diff_pane.rs");
    let node_sections = between(&diff_pane, "fn node_sections", "fn kind_label");
    let paints_selected_row = node_sections.contains("accent_selected")
        || node_sections.contains("selection.contains")
        || node_sections.contains("is_selected")
        || node_sections.contains("selected_row");
    if !paints_selected_row {
        assert!(
            !diff.contains("the selected node's row is filled with the selection colour"),
            "docs/diff-view.md claims the selected changelist row is filled; node_sections always uses transparent fill"
        );
    }
}

#[test]
fn shift_enter_search_docs_match_implementation() {
    let interface = read("docs/interface-and-graph.md");
    let shortcuts = read("docs/shortcuts.md");
    let configuration = read("docs/configuration.md");
    let chrome = read("src/ui/chrome.rs");
    let submit_line = chrome
        .lines()
        .find(|line| line.contains(".on_submit("))
        .unwrap_or("");
    let shift_enter_implemented = submit_line.contains("-1")
        || submit_line.contains("shift")
        || chrome.contains("select_next_match(s, -1)")
        || chrome.contains("select_next_match(s, if");
    if !shift_enter_implemented {
        assert!(
            !interface.contains("`Shift-Enter`"),
            "docs/interface-and-graph.md claims Shift-Enter selects the previous search match; the search on_submit always advances"
        );
        assert!(
            !shortcuts.contains("`Shift-Enter`"),
            "docs/shortcuts.md documents Shift-Enter previous match; the search on_submit always advances"
        );
        assert!(
            !configuration.contains("Shift-Enter"),
            "docs/configuration.md claims Shift-Enter match cycling; the search on_submit always advances"
        );
    }
}

#[test]
fn agent_docs_clicked_card_selection_claim_matches_context_menu() {
    let overlays = read("src/ui/overlays.rs");
    let agent = read("docs/agent.md");
    let inspector = read("docs/inspector-and-actions.md");
    let ask_slice = between(&overlays, "let selected_count", "let copy_id");
    let ask_selects_clicked = ask_slice.contains("select_only")
        || ask_slice.contains("selection.select")
        || ask_slice.contains("selection.toggle")
        || ask_slice.contains("selection.contains");
    if !ask_selects_clicked {
        assert!(
            !agent.contains("unselected card selects just that card"),
            "docs/agent.md claims activating ask agent on an unselected card selects it first; context_menu only opens the composer"
        );
        assert!(
            !agent.contains("otherwise `1`"),
            "docs/agent.md claims ask agent (N) shows N=1 for an unselected card; context_menu always uses selection.len().max(1)"
        );
        assert!(
            !inspector.contains("unselected card is selected first"),
            "docs/inspector-and-actions.md claims ask agent selects an unselected card first; context_menu does not"
        );
        assert!(
            !inspector.contains("otherwise `1`"),
            "docs/inspector-and-actions.md claims ask agent (N) shows N=1 for an unselected card; context_menu always uses selection.len().max(1)"
        );
    }
}
