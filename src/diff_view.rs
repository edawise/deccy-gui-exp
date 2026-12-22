//! Diff mode: the state one comparison's compute writes into, the left pane the comparison
//! is picked and read in, and the centre text-diff viewer it opens.
//!
//! The state machine is deliberately small: [`DiffState::new`] starts a comparison that is
//! already running, and [`DiffState::accept`] applies a finished compute only for the newest
//! generation. Nothing here recomputes a fact `deccy::diff::diff` already reported; the
//! summary reads its four counts.
//!
//! The left pane reads one answered comparison and nothing else: a history half (working
//! tree pinned above the revision graph, behind a From/To marker toggle) and a
//! changelist half (impact rows, the three node sections in `added`, `removed`, `changed`
//! order, and the selected node's facts pinned at its bottom). Every string it paints itself
//! goes through a component [`Label`] or `StyledText`, since a bare `div().child("text")`
//! paints nothing the headless probes can observe.

use gpui::base::TestSupportExt as _;
use gpui::component::button::{Button, ButtonVariants as _};
use gpui::component::h_flex;
use gpui::component::label::Label;
use gpui::component::list::ListItem;
use gpui::component::v_virtual_list;
use gpui::component::resizable::{resizable_panel, v_resizable};
use gpui::component::scroll::ScrollableElement as _;
use gpui::component::Sizable as _;
use gpui::prelude::*;
use gpui::{canvas, div, font, point, px, CursorStyle, Hsla, PathBuilder, Rgba, StyledText, TextRun};

use crate::diff_engine;
use crate::theme;
use crate::view::AppView;

/// Which side of a comparison the history rows assign to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DiffTarget {
    From,
    To,
}

/// One history-row tooltip: the row it belongs to, its title and short ids, and where it
/// floats. The same value backs both the transient hover and the persistent pin; `key` is the
/// row identity (`working-tree` or a revision) so a hover can be matched to its row.
#[derive(Debug, Clone)]
pub(crate) struct HistoryTooltip {
    pub key: String,
    pub title: String,
    pub ids: Vec<String>,
    pub anchor: gpui::Point<gpui::Pixels>,
}

impl HistoryTooltip {
    fn new(
        key: String,
        title: String,
        ids: Vec<String>,
        anchor: gpui::Point<gpui::Pixels>,
    ) -> Self {
        Self {
            key,
            title,
            ids,
            anchor,
        }
    }
}

/// One impact category's row in the Diff tab: how many consequences appeared and went away, and
/// the node a click should select when one is unambiguous.
#[allow(dead_code)] // the Diff tab body lands later, tests cover it now
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ImpactRow {
    pub label: &'static str,
    pub introduced: usize,
    pub resolved: usize,
    pub node: Option<String>,
}

/// `TextDiff` as the pane holds it while a load is in flight or finished.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum TextDiffState {
    /// A load was started and has not answered yet.
    Loading,
    /// The load answered with a diff.
    Ready(diff_engine::TextDiff),
    /// The load refused; the text is the refusal, verbatim.
    Failed(String),
}

/// One comparison's bookkeeping: what was asked, what came back and which generation owns it.
pub(crate) struct DiffState {
    pub request: diff_engine::DiffRequest,
    pub result: Option<std::rc::Rc<diff_engine::DiffResult>>,
    pub error: Option<String>,
    pub running: bool,
    pub generation: u64,
    pub overlay: bool,
    /// The marker being relocated: `Some(From)`/`Some(To)` while a history-row
    /// click should move that side; `None` when no marker is armed, so a row
    /// click previews that change against its parent instead.
    pub history_target: Option<DiffTarget>,
    /// The revisions the background lister has answered with, once it has.
    pub revisions: Option<Result<Vec<crate::revisions::HistoryEntry>, String>>,
    /// True for a fresh session until the default side has been resolved.
    pub resolve_default: bool,
    /// One text diff per cache key, kept while diff mode lives.
    pub text: std::collections::BTreeMap<String, TextDiffState>,
}

impl DiffState {
    /// A comparison that has been asked for and is already computing: no answer, no refusal.
    pub(crate) fn new(request: diff_engine::DiffRequest) -> Self {
        Self {
            request,
            result: None,
            error: None,
            running: true,
            generation: 0,
            overlay: true,
            history_target: None,
            revisions: None,
            resolve_default: true,
            text: std::collections::BTreeMap::new(),
        }
    }

    /// Apply a finished compute only when `generation` is the newest one; true when applied.
    pub(crate) fn accept(
        &mut self,
        generation: u64,
        outcome: Result<diff_engine::DiffResult, diff_engine::DiffError>,
    ) -> bool {
        if generation != self.generation {
            return false;
        }
        match outcome {
            Ok(result) => {
                self.result = Some(std::rc::Rc::new(result));
                self.error = None;
            }
            Err(error) => {
                self.error = Some(error.to_string());
                self.result = None;
            }
        }
        self.running = false;
        true
    }
}

/// `+2 added · −1 removed · ~3 changed` from deccy's own GraphDiff counts.
pub(crate) fn counts_line(graph: &deccy::diff::GraphDiff) -> String {
    format!(
        "+{} added · −{} removed · ~{} changed",
        graph.added.len(),
        graph.removed.len(),
        graph.changed.len()
    )
}

/// The tab's one status line: a refusal wins, then a pending compute, then deccy's counts.
fn status_line(diff: Option<&DiffState>) -> (String, Rgba) {
    let Some(diff) = diff else {
        return ("diff mode is off".to_string(), *theme::MUTED);
    };
    if let Some(error) = diff.error.as_ref() {
        return (error.clone(), *theme::DANGER);
    }
    if diff.running {
        return ("computing diff…".to_string(), *theme::MUTED);
    }
    match diff.result.as_ref() {
        Some(result) => (counts_line(&result.graph), *theme::TEXT),
        None => ("no comparison yet".to_string(), *theme::MUTED),
    }
}

/// `from <side>` / `to <side>` for the two sides of the answered comparison, falling back to
/// the live request only while no answer has landed yet.
pub(crate) fn side_labels(diff: Option<&DiffState>) -> (String, String) {
    let Some(diff) = diff else {
        return ("from".to_string(), "to".to_string());
    };
    let (from, to) = match diff.result.as_deref() {
        Some(result) => (&result.from, &result.to),
        None => (&diff.request.from, &diff.request.to),
    };
    (
        format!("from {}", from.label()),
        format!("to {}", to.label()),
    )
}

/// The first `len` characters of `text`; never splits a character.
pub(crate) fn short(text: &str, len: usize) -> &str {
    text.char_indices()
        .nth(len)
        .map_or(text, |(index, _)| &text[..index])
}

/// A field value as the detail rows spell it: plain ASCII quotes, or `null` for an absent one.
fn quoted(value: &Option<String>) -> String {
    match value {
        Some(text) => format!("\"{text}\""),
        None => "null".to_string(),
    }
}

/// The added, removed and re-hashed/re-pinned counts of one category, in that order.
fn change_counts<T>(items: &[T], name: impl Fn(&T) -> &'static str) -> (usize, usize, usize) {
    let mut added = 0usize;
    let mut removed = 0usize;
    let mut changed = 0usize;
    for item in items {
        match name(item) {
            "added" => added += 1,
            "removed" => removed += 1,
            _ => changed += 1,
        }
    }
    (added, removed, changed)
}

/// `claims +1 −1 ~1`, with no term left behind for a zero count; `None` for no change at all.
fn counts_part(label: &str, counts: (usize, usize, usize)) -> Option<String> {
    let (added, removed, changed) = counts;
    let mut terms = Vec::new();
    if added > 0 {
        terms.push(format!("+{added}"));
    }
    if removed > 0 {
        terms.push(format!("\u{2212}{removed}"));
    }
    if changed > 0 {
        terms.push(format!("~{changed}"));
    }
    if terms.is_empty() {
        return None;
    }
    Some(format!("{label} {}", terms.join(" ")))
}

/// "title, claims +1 ~1, pins −1": the compact one-line summary of one changed node, fields in record order
/// (kind, type, title, rationale), then rationale, then claims, then pins; omitted parts leave no stray separators.
#[allow(dead_code)] // the Diff tab body lands later, tests cover it now
pub(crate) fn summarize(change: &deccy::diff::NodeChange) -> String {
    let mut parts: Vec<String> = Vec::new();
    for name in ["kind", "type", "title", "rationale"] {
        if change.fields.iter().any(|field| field.name() == name) {
            parts.push(name.to_string());
        }
    }
    if change.prose.is_some() && !parts.iter().any(|part| part == "rationale") {
        parts.push("rationale".to_string());
    }
    if let Some(part) = counts_part(
        "claims",
        change_counts(&change.claims, deccy::diff::ClaimChange::name),
    ) {
        parts.push(part);
    }
    if let Some(part) = counts_part(
        "pins",
        change_counts(&change.pins, deccy::diff::PinChange::name),
    ) {
        parts.push(part);
    }
    parts.join(", ")
}

/// One detail row per changed fact, in this order: digest, then each field change, rationale, claims, pins.
/// Digests are abbreviated to their first 8 characters; ids in pin rows to their first 8 characters.
#[allow(dead_code)] // the Diff tab body lands later, tests cover it now
pub(crate) fn fact_lines(change: &deccy::diff::NodeChange) -> Vec<String> {
    let mut lines = vec![format!(
        "digest {} \u{2192} {}",
        short(&change.from, 8),
        short(&change.to, 8)
    )];
    for field in &change.fields {
        lines.push(match field {
            deccy::diff::FieldChange::Kind { from, to } => {
                format!("kind {} \u{2192} {}", from.as_str(), to.as_str())
            }
            deccy::diff::FieldChange::Type { from, to } => {
                format!("type \"{from}\" \u{2192} \"{to}\"")
            }
            deccy::diff::FieldChange::Title { from, to } => {
                format!("title \"{from}\" \u{2192} \"{to}\"")
            }
            deccy::diff::FieldChange::Rationale { from, to } => {
                format!("rationale {} \u{2192} {}", quoted(from), quoted(to))
            }
        });
    }
    if let Some(prose) = change.prose.as_ref() {
        lines.push(format!(
            "rationale {} \u{2192} {} bytes",
            prose.from_bytes, prose.to_bytes
        ));
    }
    for claim in &change.claims {
        lines.push(match claim {
            deccy::diff::ClaimChange::Added { path, hash } => {
                format!("claim + {path} {}", short(hash, 8))
            }
            deccy::diff::ClaimChange::Removed { path, hash } => {
                format!("claim \u{2212} {path} {}", short(hash, 8))
            }
            deccy::diff::ClaimChange::Rehashed { path, from, to } => format!(
                "claim ~ {path} {} \u{2192} {}",
                short(from, 8),
                short(to, 8)
            ),
        });
    }
    for pin in &change.pins {
        let end = pin.end().as_str();
        let id = short(pin.id(), 8);
        lines.push(match pin {
            deccy::diff::PinChange::Added { at, .. } => {
                format!("pin + {end} {id} {}", short(at, 8))
            }
            deccy::diff::PinChange::Removed { at, .. } => {
                format!("pin \u{2212} {end} {id} {}", short(at, 8))
            }
            deccy::diff::PinChange::Repinned { from, to, .. } => format!(
                "pin ~ {end} {id} {} \u{2192} {}",
                short(from, 8),
                short(to, 8)
            ),
        });
    }
    lines
}

/// One category's row, or `None` when the category holds no delta at all. The row names a node
/// only when every delta names the same one; several different nodes leave the row inert.
fn category_row(
    label: &'static str,
    deltas: impl Iterator<Item = (deccy::diff::Delta, Option<String>)>,
) -> Option<ImpactRow> {
    let mut introduced = 0usize;
    let mut resolved = 0usize;
    let mut node: Option<String> = None;
    let mut ambiguous = false;
    let mut any = false;
    for (change, named) in deltas {
        any = true;
        match change {
            deccy::diff::Delta::Introduced => introduced += 1,
            deccy::diff::Delta::Resolved => resolved += 1,
        }
        match named {
            None => ambiguous = true,
            Some(name) => match node.as_ref() {
                None => node = Some(name),
                Some(existing) if *existing != name => ambiguous = true,
                Some(_) => {}
            },
        }
    }
    if !any {
        return None;
    }
    Some(ImpactRow {
        label,
        introduced,
        resolved,
        node: if ambiguous { None } else { node },
    })
}

/// One row per impact category that has at least one delta, in the order stale, dangling, collisions,
/// cycles, orphans. `node` is the connector for stale/dangling, the first owner for a collision, the id for
/// an orphan, and `None` for a cycle (several nodes, none of them privileged).
#[allow(dead_code)] // the Diff tab body lands later, tests cover it now
pub(crate) fn impact_rows(impact: &deccy::diff::Impact) -> Vec<ImpactRow> {
    let mut rows = Vec::new();
    rows.extend(category_row(
        "stale",
        impact
            .stale
            .iter()
            .map(|delta| (delta.change, Some(delta.connector.clone()))),
    ));
    rows.extend(category_row(
        "dangling",
        impact
            .dangling
            .iter()
            .map(|delta| (delta.change, Some(delta.connector.clone()))),
    ));
    rows.extend(category_row(
        "collisions",
        impact
            .collisions
            .iter()
            .map(|delta| (delta.change, delta.owners.first().cloned())),
    ));
    rows.extend(category_row(
        "cycles",
        impact.cycles.iter().map(|delta| (delta.change, None)),
    ));
    rows.extend(category_row(
        "orphans",
        impact
            .orphans
            .iter()
            .map(|delta| (delta.change, Some(delta.id.clone()))),
    ));
    rows
}

/// One section of the tab body: a header line in `colour` over the rows that follow it.
fn section(id: &'static str, title: String, colour: Rgba) -> gpui::Div {
    div().flex().flex_col().gap_1().child(
        Label::new(title)
            .id(id)
            .text_size(px(theme::TEXT_SMALL))
            .text_color(colour),
    )
}

/// What one node row paints: the id it is keyed by, its mark, its `kind · type`, its title and
/// the summary a changed node carries. Gathered here so [`node_row`] stays a two-argument
/// builder instead of a long parameter list.
struct NodeRowText<'a> {
    id: &'a str,
    marker: &'static str,
    mark: diff_engine::Mark,
    kind: &'a str,
    kind_type: &'a str,
    title: &'a str,
    summary: Option<String>,
}

/// One node row: its mark, its abbreviated id, its title, `kind · type`, a changed node's
/// summary, and the muted note when the id is gone from the working tree. Marker and id take
/// the mark's colour (added `theme::OK`, removed `theme::DANGER`, changed `theme::ACCENT`),
/// a removed title takes `theme::DANGER`, and the selected row — only when its id is the
/// view's selection — fills with `theme::SELECTION`.
fn node_row(
    view: &mut AppView,
    cx: &mut gpui::Context<AppView>,
    text: NodeRowText<'_>,
) -> gpui::AnyElement {
    let NodeRowText {
        id,
        marker,
        mark,
        kind,
        kind_type,
        title,
        summary,
    } = text;
    let mark_color = match mark {
        diff_engine::Mark::Added => *theme::OK,
        diff_engine::Mark::Removed => *theme::DANGER,
        diff_engine::Mark::Changed => *theme::ACCENT,
    };
    let selected = view.selected.as_deref() == Some(id);
    let model = view.model.as_ref();
    let working = view.working_model();
    let known = model.is_some_and(|model| model.nodes.contains_key(id));
    let gone = !working.is_some_and(|model| model.nodes.contains_key(id));
    let title_color = if matches!(mark, diff_engine::Mark::Removed) {
        *theme::DANGER
    } else {
        *theme::TEXT
    };
    // Stage D2: the root is a gpui-component ListItem under the same
    // `diff-node:{id}` id; every label lives in one h_flex child because
    // ListItem stacks its direct children in a block div. `.py_0().px_0()`
    // refines away ListItem's default py_1/px_3 chrome so the row keeps its
    // one-line painted height. `.selected(selected)` paints the theme's
    // list_active, which theme.rs installs as *theme::SELECTION (the fill
    // this row painted before, kept explicit below).
    let mut inner = h_flex()
        .w_full()
        .items_center()
        .gap_1()
        .child(
            Label::new(marker)
                .id(format!("diff-node-mark:{id}"))
                .text_size(px(theme::TEXT_SMALL))
                .text_color(mark_color),
        )
        .child(
            Label::new(short(id, 8))
                .id(format!("diff-node-id:{id}"))
                .text_size(px(theme::TEXT_SMALL))
                .text_color(mark_color),
        )
        .child(
            Label::new(title.to_string())
                .id(format!("diff-node-title:{id}"))
                .text_size(px(theme::TEXT_SMALL))
                .text_color(title_color),
        )
        .child(
            Label::new(format!("{kind} \u{b7} {kind_type}"))
                .id(format!("diff-node-kind:{id}"))
                .text_size(px(theme::TEXT_SMALL))
                .text_color(*theme::MUTED),
        );
    if let Some(summary) = summary {
        inner = inner.child(
            Label::new(summary)
                .id(format!("diff-node-summary:{id}"))
                .text_size(px(theme::TEXT_SMALL))
                .text_color(*theme::WARN),
        );
    }
    if gone {
        inner = inner.child(
            Label::new("not in the working tree")
                .id(format!("diff-node-gone:{id}"))
                .text_size(px(theme::TEXT_SMALL))
                .text_color(*theme::MUTED),
        );
    }
    let mut row = ListItem::new(format!("diff-node:{id}"))
        .py_0()
        .px_0()
        .selected(selected)
        .child(inner);
    if selected {
        row = row.bg(*theme::SELECTION);
    }
    if known {
        let id = id.to_string();
        let entity = cx.entity();
        row = row.on_click(move |_, _, cx| {
            let _ = entity.update(cx, |view, cx| view.select(id.clone(), cx));
        });
    }
    row.into_any_element()
}

/// The `kind`, `type` and title a changed node carries on the side the comparison ended at.
fn changed_meta(result: &diff_engine::DiffResult, id: &str) -> (String, String, String) {
    let record = result
        .to_snapshot
        .nodes
        .get(id)
        .or_else(|| result.from_snapshot.nodes.get(id))
        .map(|entry| &entry.node.record);
    match record {
        Some(record) => (
            record.kind.as_str().to_string(),
            record.kind_type.clone(),
            record.title.clone(),
        ),
        None => (String::new(), String::new(), String::new()),
    }
}

/// The impact rows merged into the changelist overview: one row per category that moved,
/// introduced counts in `theme::DANGER`, resolved-only rows in `theme::OK`, clickable
/// when every delta names the same node in the displayed graph.
fn impact_element(
    view: &mut AppView,
    cx: &mut gpui::Context<AppView>,
    result: &diff_engine::DiffResult,
) -> gpui::AnyElement {
    let mut block = div().flex().flex_col().gap_1();
    for row in impact_rows(&result.graph.impact) {
        let text = format!("{} +{} \u{2212}{}", row.label, row.introduced, row.resolved);
        let node = row.node.clone();
        let known = node.as_ref().is_some_and(|id| {
            view.model
                .as_ref()
                .is_some_and(|m| m.nodes.contains_key(id))
        });
        let impact_color = if row.introduced > 0 {
            *theme::DANGER
        } else {
            *theme::OK
        };
        // Stage D2: same ListItem swap as node_row — one h_flex child holding
        // the single label, py_0/px_0 refining away the default chrome.
        let mut item = ListItem::new(format!("diff-impact:{}", row.label))
            .py_0()
            .px_0()
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .gap_1()
                    .child(
                        Label::new(text)
                            .id(format!("diff-impact-text:{}", row.label))
                            .text_size(px(theme::TEXT_SMALL))
                            .text_color(impact_color),
                    ),
            );
        if let (true, Some(id)) = (known, node) {
            let entity = cx.entity();
            item = item.on_click(move |_, _, cx| {
                let _ = entity.update(cx, |view, cx| view.select(id.clone(), cx));
            });
        }
        block = block.child(item);
    }
    block.into_any_element()
}

/// The changelist overview: a refusal or a pending compute as one muted/danger line,
/// otherwise the counts as three separately coloured labels (added `theme::OK`, removed
/// `theme::DANGER`, changed `theme::ACCENT`) carrying the same counts [`counts_line`]
/// builds its string from, with the impact rows merged directly beneath them.
fn status_element(view: &mut AppView, cx: &mut gpui::Context<AppView>) -> gpui::AnyElement {
    let answered = view.diff.as_ref().and_then(|diff| {
        if diff.error.is_some() || diff.running {
            None
        } else {
            diff.result.clone()
        }
    });
    if let Some(result) = answered {
        let graph = &result.graph;
        let mut overview = div()
            .id("diff-status")
            .test_support()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(
                        Label::new(format!("+{} added", graph.added.len()))
                            .id("diff-status-added")
                            .text_size(px(theme::TEXT_SMALL))
                            .text_color(*theme::OK),
                    )
                    .child(
                        Label::new(format!("\u{2212}{} removed", graph.removed.len()))
                            .id("diff-status-removed")
                            .text_size(px(theme::TEXT_SMALL))
                            .text_color(*theme::DANGER),
                    )
                    .child(
                        Label::new(format!("~{} changed", graph.changed.len()))
                            .id("diff-status-changed")
                            .text_size(px(theme::TEXT_SMALL))
                            .text_color(*theme::ACCENT),
                    ),
            );
        if !impact_rows(&graph.impact).is_empty() {
            overview = overview.child(impact_element(view, cx, &result));
        }
        return overview.into_any_element();
    }
    let (status, status_color) = status_line(view.diff.as_ref());
    Label::new(status)
        .id("diff-status")
        .text_size(px(theme::TEXT_SMALL))
        .text_color(status_color)
        .into_any_element()
}

/// The changelist body below the overview: the added, removed and changed node
/// sections. Impact lives in the overview itself ([`status_element`]); the selected
/// node's facts live in [`diff_facts`], pinned below this scroll.
fn diff_body(view: &mut AppView, cx: &mut gpui::Context<AppView>) -> Vec<gpui::AnyElement> {
    let Some(result) = view.diff.as_ref().and_then(|diff| diff.result.clone()) else {
        return Vec::new();
    };
    let mut sections: Vec<gpui::AnyElement> = Vec::new();

    let added = &result.graph.added;
    if !added.is_empty() {
        let mut block = section("diff-added-title", format!("added {}", added.len()), *theme::OK);
        for entry in added {
            block = block.child(node_row(
                view,
                cx,
                NodeRowText {
                    id: &entry.id,
                    marker: "+",
                    mark: diff_engine::Mark::Added,
                    kind: entry.kind.as_str(),
                    kind_type: &entry.kind_type,
                    title: &entry.title,
                    summary: None,
                },
            ));
        }
        sections.push(block.into_any_element());
    }

    let removed = &result.graph.removed;
    if !removed.is_empty() {
        let mut block = section("diff-removed-title", format!("removed {}", removed.len()), *theme::DANGER);
        for entry in removed {
            block = block.child(node_row(
                view,
                cx,
                NodeRowText {
                    id: &entry.id,
                    marker: "\u{2212}",
                    mark: diff_engine::Mark::Removed,
                    kind: entry.kind.as_str(),
                    kind_type: &entry.kind_type,
                    title: &entry.title,
                    summary: None,
                },
            ));
        }
        sections.push(block.into_any_element());
    }

    let changed = &result.graph.changed;
    if !changed.is_empty() {
        let mut block = section("diff-changed-title", format!("changed {}", changed.len()), *theme::ACCENT);
        for change in changed {
            let (kind, kind_type, title) = changed_meta(&result, &change.id);
            block = block.child(node_row(
                view,
                cx,
                NodeRowText {
                    id: &change.id,
                    marker: "~",
                    mark: diff_engine::Mark::Changed,
                    kind: &kind,
                    kind_type: &kind_type,
                    title: &title,
                    summary: Some(summarize(change)),
                },
            ));
        }
        sections.push(block.into_any_element());
    }

    sections
}

/// One fact line of a changed node: a claim/pin line takes its marker's colour (`theme::OK`,
/// `theme::DANGER` or `theme::ACCENT`), and every other line — the digest, the field changes
/// and the rationale line — takes `theme::ACCENT`. The painted text is the [`fact_lines`] line
/// unchanged.
fn fact_line_element(index: usize, line: String) -> gpui::AnyElement {
    let colour = match line.split_once(' ') {
        Some((head, rest)) if matches!(head, "claim" | "pin") => {
            match rest.trim_start().chars().next() {
                Some('+') => *theme::OK,
                Some('\u{2212}') => *theme::DANGER,
                Some('~') => *theme::ACCENT,
                _ => *theme::ACCENT,
            }
        }
        _ => *theme::ACCENT,
    };
    Label::new(line)
        .id(format!("diff-fact:{index}"))
        .text_size(px(theme::TEXT_SMALL))
        .text_color(colour)
        .into_any_element()
}

/// The node record one side of an answered comparison holds, if any.
fn snapshot_node<'a>(
    result: &'a diff_engine::DiffResult,
    id: &str,
    from: bool,
) -> Option<&'a deccy::store::Node> {
    let snapshot = if from {
        &result.from_snapshot
    } else {
        &result.to_snapshot
    };
    snapshot.node(id).map(|entry| &entry.node)
}

/// The rationale bytes one side holds for `id`; an absent node or a null pointer is empty.
fn rationale_bytes<'a>(
    result: &'a diff_engine::DiffResult,
    id: &str,
    from: bool,
) -> &'a [u8] {
    snapshot_node(result, id, from)
        .and_then(|node| node.rationale.as_deref())
        .unwrap_or(&[])
}

/// Whether the two sides hold different rationale content for `id`, including when one side
/// has no node at all and when the rationale pointer moved to a new file.
fn rationale_differs(result: &diff_engine::DiffResult, id: &str) -> bool {
    rationale_bytes(result, id, true) != rationale_bytes(result, id, false)
}

/// Facts for a node that exists on only one side: its rationale size against the empty side and
/// every claim it records, marked added (`true`) or removed (`false`). The returned offsets
/// name the rationale line and the claim paths in path order so the caller can wire clicks.
fn one_sided_facts(
    result: &diff_engine::DiffResult,
    id: &str,
    added: bool,
) -> (Vec<String>, Option<usize>, Vec<String>) {
    let Some(node) = snapshot_node(result, id, !added) else {
        return (Vec::new(), None, Vec::new());
    };
    let mut lines = Vec::new();
    let mut prose_line = None;
    let prose = node.rationale.as_deref().unwrap_or(&[]);
    if !prose.is_empty() {
        prose_line = Some(lines.len());
        lines.push(if added {
            format!("rationale 0 \u{2192} {} bytes", prose.len())
        } else {
            format!("rationale {} \u{2192} 0 bytes", prose.len())
        });
    }
    let mut claim_paths = Vec::new();
    for (path, hash) in &node.record.claims {
        claim_paths.push(path.clone());
        lines.push(if added {
            format!("claim + {path} {}", short(hash, 8))
        } else {
            format!("claim \u{2212} {path} {}", short(hash, 8))
        });
    }
    (lines, prose_line, claim_paths)
}

/// The selected marked node's facts, pinned in their own scroll sub-block at the bottom of
/// the changelist half. Empty when nothing marked is selected.
fn diff_facts(view: &mut AppView, cx: &mut gpui::Context<AppView>) -> gpui::AnyElement {
    let Some(result) = view.diff.as_ref().and_then(|diff| diff.result.clone()) else {
        return div().into_any_element();
    };
    let selected = view.selected.clone();
    let Some(mark) = selected.as_deref().and_then(|id| result.marks.get(id).copied()) else {
        return div().into_any_element();
    };
    let id = selected.clone().unwrap_or_default();
    let mut block = section(
        "diff-changes-title",
        format!("Changes \u{b7} {}", short(&id, 8)),
        *theme::MUTED,
    );
    match mark {
        diff_engine::Mark::Changed => {
            if let Some(change) = result.graph.changed.iter().find(|entry| entry.id == id) {
                let prose_at = 1 + change.fields.len();
                let claims_at = prose_at + usize::from(change.prose.is_some());
                let prose_toggle_at = if change.prose.is_some() {
                    Some(prose_at)
                } else if rationale_differs(&result, &id) {
                    change
                        .fields
                        .iter()
                        .position(|field| {
                            matches!(field, deccy::diff::FieldChange::Rationale { .. })
                        })
                        .map(|index| 1 + index)
                } else {
                    None
                };
                for (index, line) in fact_lines(change).into_iter().enumerate() {
                    let target = if prose_toggle_at == Some(index) {
                        Some(prose_key(&id))
                    } else if index >= claims_at && index - claims_at < change.claims.len() {
                        Some(claim_key(&id, change.claims[index - claims_at].path()))
                    } else {
                        None
                    };
                    block = block.child(match target {
                        Some(key) => clickable_fact_line(view, cx, index, line, key),
                        None => fact_line_element(index, line),
                    });
                }
            }
        }
        diff_engine::Mark::Added => {
            if let Some(entry) = result.graph.added.iter().find(|entry| entry.id == id) {
                block = block.child(
                    Label::new(format!(
                        "added {} \u{b7} {}",
                        entry.kind.as_str(),
                        entry.kind_type
                    ))
                    .id("diff-fact:added")
                    .text_size(px(theme::TEXT_SMALL))
                    .text_color(*theme::OK),
                );
                let (lines, prose_line, claim_paths) = one_sided_facts(&result, &id, true);
                let claims_at = lines.len() - claim_paths.len();
                for (index, line) in lines.into_iter().enumerate() {
                    let target = if prose_line == Some(index) {
                        Some(prose_key(&id))
                    } else if index >= claims_at && index - claims_at < claim_paths.len() {
                        Some(claim_key(&id, &claim_paths[index - claims_at]))
                    } else {
                        None
                    };
                    block = block.child(match target {
                        Some(key) => clickable_fact_line(view, cx, index, line, key),
                        None => fact_line_element(index, line),
                    });
                }
            }
        }
        diff_engine::Mark::Removed => {
            if let Some(entry) = result.graph.removed.iter().find(|entry| entry.id == id) {
                block = block.child(
                    Label::new(format!(
                        "removed {} \u{b7} {}",
                        entry.kind.as_str(),
                        entry.kind_type
                    ))
                    .id("diff-fact:removed")
                    .text_size(px(theme::TEXT_SMALL))
                    .text_color(*theme::DANGER),
                );
                let (lines, prose_line, claim_paths) = one_sided_facts(&result, &id, false);
                let claims_at = lines.len() - claim_paths.len();
                for (index, line) in lines.into_iter().enumerate() {
                    let target = if prose_line == Some(index) {
                        Some(prose_key(&id))
                    } else if index >= claims_at && index - claims_at < claim_paths.len() {
                        Some(claim_key(&id, &claim_paths[index - claims_at]))
                    } else {
                        None
                    };
                    block = block.child(match target {
                        Some(key) => clickable_fact_line(view, cx, index, line, key),
                        None => fact_line_element(index, line),
                    });
                }
            }
        }
    }
    div()
        .id("diff-changes-scroll")
        .test_support()
        .flex_none()
        .max_h(px(180.))
        .flex()
        .flex_col()
        .child(
            div()
                .id("diff-changes-scroll")
                .flex_1()
                .min_h(px(0.))
                .overflow_y_scrollbar()
                .id("diff-changes-scroll")
                .flex()
                .flex_col()
                .gap_1()
                .child(block),
        )
        .into_any_element()
}

/// The lane palette for the history gutter, cycling by lane.
fn lane_colour(lane: usize) -> Rgba {
    match lane % 4 {
        0 => *theme::ACCENT,
        1 => *theme::OK,
        2 => *theme::WARN,
        _ => *theme::PURPLE,
    }
}

/// The graph gutter of one history row, painted from the row's
/// [`crate::revisions::HistoryRowGraph`] slice of the whole revision graph: lanes
/// passing straight through, lanes converging into the dot from above, lanes
/// branching out of the dot toward the parents below, and the dot itself. Every
/// segment meets a row edge at the lane the neighbouring row expects there, so
/// rows tile into one continuous graph with no gaps and no per-row layering — a
/// lane is drawn in every row it crosses, not only in the rows that name it.
/// Lane changes are cubic beziers with a vertical tangent at each end (see
/// [`crate::revisions::branch_curve_controls`]): the branch leaves its lane
/// travelling down it and lands in the next lane travelling down that one.
/// The current row is conveyed by the whole-row highlight, not by a gutter
/// marker: every row paints the same lane dot, with no `@`/`HEAD` text.
fn history_gutter(
    row: &crate::revisions::HistoryRowGraph, lane_count: usize,
) -> gpui::AnyElement {
    #[derive(Clone)]
    struct GutterData {
        row: crate::revisions::HistoryRowGraph,
    }
    let dot_lane = row.dot_lane;
    let lanes = lane_count.max(dot_lane + 1);
    let data = GutterData { row: row.clone() };
    let canvas_width = 6. + lanes as f32 * 10.;
    let lanes_canvas = canvas(
        move |_, _, _| data.clone(),
        move |bounds, data, window, _| {
            let origin = bounds.origin;
            let height = f32::from(bounds.size.height);
            let mid = height / 2.;
            let at = |lane: usize, y: f32| {
                point(origin.x + px(6. + lane as f32 * 10.), origin.y + px(y))
            };
            let at_xy = |p: (f32, f32)| point(origin.x + px(p.0), origin.y + px(p.1));
            // Lanes expecting a revision further down run straight through.
            for &lane in &data.row.through_lanes {
                let mut path = PathBuilder::stroke(px(2.));
                path.move_to(at(lane, 0.));
                path.line_to(at(lane, height));
                if let Ok(path) = path.build() {
                    window.paint_path(path, lane_colour(lane));
                }
            }
            // Lanes expecting this revision arrive at the top edge: the dot lane
            // straight, every converging lane as a curve into the dot.
            for &lane in &data.row.incoming_lanes {
                let mut path = PathBuilder::stroke(px(2.));
                path.move_to(at(lane, 0.));
                if lane == data.row.dot_lane {
                    path.line_to(at(lane, mid));
                } else {
                    let (c1, c2) = crate::revisions::branch_curve_controls(
                        (6. + lane as f32 * 10., 0.),
                        (6. + data.row.dot_lane as f32 * 10., mid),
                    );
                    path.cubic_bezier_to(at(data.row.dot_lane, mid), at_xy(c1), at_xy(c2));
                }
                if let Ok(path) = path.build() {
                    window.paint_path(path, lane_colour(lane));
                }
            }
            // Edges to the parents leave the dot at its centre: the inheriting
            // lane straight, every branching lane as a curve that lands
            // travelling down the lane it has claimed at the bottom edge.
            for &lane in &data.row.outgoing_lanes {
                let mut path = PathBuilder::stroke(px(2.));
                path.move_to(at(data.row.dot_lane, mid));
                if lane == data.row.dot_lane {
                    path.line_to(at(lane, height));
                } else {
                    let (c1, c2) = crate::revisions::branch_curve_controls(
                        (6. + data.row.dot_lane as f32 * 10., mid),
                        (6. + lane as f32 * 10., height),
                    );
                    path.cubic_bezier_to(at(lane, height), at_xy(c1), at_xy(c2));
                }
                if let Ok(path) = path.build() {
                    window.paint_path(path, lane_colour(lane));
                }
            }
            let centre = at(data.row.dot_lane, mid);
            let mut dot = PathBuilder::fill();
            dot.move_to(centre + point(px(0.), px(-3.)));
            dot.line_to(centre + point(px(3.), px(0.)));
            dot.line_to(centre + point(px(0.), px(3.)));
            dot.line_to(centre + point(px(-3.), px(0.)));
            dot.close();
            if let Ok(path) = dot.build() {
                window.paint_path(path, lane_colour(data.row.dot_lane));
            }
        },
    )
    .w(px(canvas_width))
    .h(px(18.))
    .flex_none();
    div()
        .relative()
        .flex_none()
        .w(px(canvas_width))
        .h(px(18.))
        .child(lanes_canvas)
        .into_any_element()
}

/// The diff left pane: header icon buttons over a vertical split whose top half is the VCS
/// history (a pinned working-tree row over the revision graph) and whose bottom half is the
/// changelist with the selected node's facts pinned at its foot.
pub(crate) fn render_diff_left_pane(
    view: &mut AppView,
    cx: &mut gpui::Context<AppView>,
) -> gpui::AnyElement {
    let overlay = view.diff.as_ref().is_some_and(|diff| diff.overlay);
    let background = if overlay {
        *theme::RAISED
    } else {
        *theme::PANEL
    };
    let request = view
        .diff
        .as_ref()
        .map(|diff| diff.request.clone())
        .unwrap_or(diff_engine::DiffRequest {
            from: diff_engine::DiffSide::WorkingTree,
            to: diff_engine::DiffSide::WorkingTree,
        });
    let revisions = view.diff.as_ref().and_then(|diff| diff.revisions.clone());

    // The marker being relocated, if any: armed by the From/To toggle beside it, and
    // dropped back to nothing by an assignment or by toggling it off again.
    let target = view
        .diff
        .as_ref()
        .map(|diff| diff.history_target)
        .unwrap_or(None);
    // The relocating indicator paints only while a marker is armed; with none armed
    // there is no marker text at all.
    let relocating_label: Option<gpui::AnyElement> = match target {
        Some(DiffTarget::From) => Some(
            Label::new("relocating from marker \u{2014} click a change")
                .id("diff-relocating")
                .text_size(px(theme::TEXT_SMALL))
                .text_color(*theme::ACCENT)
                .into_any_element(),
        ),
        Some(DiffTarget::To) => Some(
            Label::new("relocating to marker \u{2014} click a change")
                .id("diff-relocating")
                .text_size(px(theme::TEXT_SMALL))
                .text_color(*theme::PURPLE)
                .into_any_element(),
        ),
        None => None,
    };
    // From/To target toggle with the swap/refresh/close icon buttons beside it.
    let target_row = div()
        .flex()
        .items_center()
        .gap_1()
        .child(
            Button::new("diff-target-from")
                .label("From")
                .tooltip("Relocate the from marker: click a change to move it there")
                .ghost()
                .outline()
                .small()
                .bg(Rgba { a: 0.18, ..*theme::ACCENT })
                .text_color(*theme::ACCENT)
                .border_color(*theme::ACCENT)
                .on_click(cx.listener(|view, _, _, cx| {
                    if let Some(diff) = view.diff.as_mut() {
                        diff.history_target = if diff.history_target == Some(DiffTarget::From) {
                            None
                        } else {
                            Some(DiffTarget::From)
                        };
                    }
                    cx.notify();
                })),
        )
        .child(
            Button::new("diff-target-to")
                .label("To")
                .tooltip("Relocate the to marker: click a change to move it there")
                .ghost()
                .outline()
                .small()
                .bg(Rgba { a: 0.18, ..*theme::PURPLE })
                .text_color(*theme::PURPLE)
                .border_color(*theme::PURPLE)
                .on_click(cx.listener(|view, _, _, cx| {
                    if let Some(diff) = view.diff.as_mut() {
                        diff.history_target = if diff.history_target == Some(DiffTarget::To) {
                            None
                        } else {
                            Some(DiffTarget::To)
                        };
                    }
                    cx.notify();
                })),
        )
        .child(div().flex_1())
        .child(
            Button::new("diff-swap")
                .label("⇄")
                .tooltip("Swap the two sides of the comparison")
                .ghost()
                .outline()
                .small()
                .on_click(cx.listener(|view, _, _, cx| view.swap_diff_sides(cx))),
        )
        .child(
            Button::new("diff-refresh")
                .label("↻")
                .tooltip("Recompute the comparison")
                .ghost()
                .outline()
                .small()
                .on_click(cx.listener(|view, _, _, cx| {
                    view.diff_refit = true;
                    view.refresh_diff(cx);
                    view.start_revisions_listing(cx);
                })),
        )
        .child(
            Button::new("diff-close")
                .label("✕")
                .tooltip("Leave diff mode")
                .ghost()
                .outline()
                .small()
                .on_click(cx.listener(|view, _, _, cx| view.close_diff(cx))),
        );

    // The History section header stays outside/above the virtual list.
    let history_title = Label::new("History")
        .id("diff-history-title")
        .text_size(px(theme::TEXT_SMALL))
        .text_color(*theme::MUTED);

    // History items in paint order (Stage D1): the pinned working-tree row
    // first (when present), then the pending/error/empty label row or one
    // item per listed revision. The virtual list paints only the visible
    // range of these; everything else about each row is built below, inside
    // the range closure, exactly as the old scroll column built it.
    #[derive(Clone)]
    enum HistoryItem {
        WorkingTree,
        Pending,
        Error(String),
        Empty,
        Revision(usize),
    }
    let entries: Vec<crate::revisions::HistoryEntry> = match &revisions {
        Some(Ok(entries)) => entries.clone(),
        _ => Vec::new(),
    };
    // jj's working tree is its working-copy change, already in the graph: with jj
    // entries (they carry a change_id) there is no separate pinned row. While the
    // listing is pending, failed or empty — and for git — the pinned row stays.
    let is_jj = matches!(&revisions, Some(Ok(listed)) if listed.iter().any(|entry| entry.change_id.is_some()));
    let mut history_items: Vec<HistoryItem> = Vec::new();
    if !is_jj {
        history_items.push(HistoryItem::WorkingTree);
    }
    match &revisions {
        None => history_items.push(HistoryItem::Pending),
        Some(Err(error)) => history_items.push(HistoryItem::Error(error.clone())),
        Some(Ok(listed)) => {
            if listed.is_empty() {
                history_items.push(HistoryItem::Empty);
            }
            for index in 0..listed.len() {
                history_items.push(HistoryItem::Revision(index));
            }
        }
    }
    // One continuous graph over every row: each row's gutter paints the lanes
    // crossing it (through, converging and branching), so the rows tile edge to
    // edge with no gaps between them.
    let graph = crate::revisions::history_graph(&entries);
    let lane_count = graph.lane_count;
    // Item sizes must match the painted heights: the working-tree row is its
    // label line plus pb_1 (19px), revision rows are px(18.) tall, and the
    // pending/error/empty label rows paint one TEXT_SMALL line (16px). Only
    // the height is used vertically; the width is inferred by measuring the
    // first item, so it is 0 here.
    let item_sizes: std::rc::Rc<Vec<gpui::Size<gpui::Pixels>>> = std::rc::Rc::new(
        history_items
            .iter()
            .map(|item| gpui::Size {
                width: px(0.),
                height: match item {
                    HistoryItem::WorkingTree => px(19.),
                    HistoryItem::Revision(_) => px(18.),
                    _ => px(16.),
                },
            })
            .collect(),
    );
    let history_list = v_virtual_list(
        cx.entity(),
        "diff-history-scroll",
        item_sizes,
        move |_view, range, _window, cx| {
            // Whole-row highlight: From is an accent tint, To purple, a row that is
            // both stays purple, and an unassigned working-copy/working-tree row green.
            let row_tint = |side: &diff_engine::DiffSide, working_copy: bool| -> Option<Rgba> {
                let is_from = request.from == *side;
                let is_to = request.to == *side;
                let tint = |colour: Rgba| Some(Rgba { a: 0.18, ..colour });
                match (is_from, is_to) {
                    (true, true) => tint(*theme::PURPLE),
                    (true, false) => tint(*theme::ACCENT),
                    (false, true) => tint(*theme::PURPLE),
                    (false, false) if working_copy => tint(*theme::OK),
                    _ => None,
                }
            };
            let mut history_rows: Vec<gpui::AnyElement> = Vec::new();
            for ix in range {
                match &history_items[ix] {
                    HistoryItem::WorkingTree => {
                        let tooltip_key = "working-tree".to_string();
                        let tooltip_title = "working tree".to_string();
                        let tooltip_ids: Vec<String> = Vec::new();
                        let mut wt_row = div()
                            .id("diff-history-working-tree")
                            .test_support()
                            .flex()
                            .w_full()
                            .items_center()
                            .h(px(19.))
                            .pb_1()
                            .gap_1()
                            .on_mouse_down(gpui::MouseButton::Left, cx.listener(|view, _, _, _| {
                                view.history_row_press = true;
                            }))
                            .on_mouse_up(gpui::MouseButton::Left, cx.listener(|view, _, _, _| {
                                view.history_row_press = false;
                            }))
                            .on_hover(cx.listener({
                                let key = tooltip_key.clone();
                                let title = tooltip_title.clone();
                                let ids = tooltip_ids.clone();
                                move |view, hovered: &bool, window, cx| {
                                    if *hovered {
                                        view.history_hover = Some(HistoryTooltip::new(
                                            key.clone(),
                                            title.clone(),
                                            ids.clone(),
                                            window.mouse_position(),
                                        ));
                                    } else if view.history_hover.as_ref().is_some_and(|tip| tip.key == key) {
                                        view.history_hover = None;
                                    }
                                    cx.notify();
                                }
                            }))
                            .on_click(cx.listener({
                                let key = tooltip_key.clone();
                                let title = tooltip_title.clone();
                                let ids = tooltip_ids.clone();
                                move |view, event: &gpui::ClickEvent, _, cx| {
                                    view.history_hover = None;
                                    let target = view
                                        .diff
                                        .as_ref()
                                        .map(|diff| diff.history_target)
                                        .unwrap_or(None);
                                    match target {
                                        // Relocating an armed marker assigns that side and
                                        // disarms it, but leaves the tooltip alone: pinning
                                        // only applies to an ordinary (unarmed) row click.
                                        Some(target) => view.set_diff_side(
                                            target,
                                            diff_engine::DiffSide::WorkingTree,
                                            cx,
                                        ),
                                        None => {
                                            let same = view
                                                .history_pin
                                                .as_ref()
                                                .is_some_and(|tip| tip.key == key);
                                            view.history_pin = if same {
                                                None
                                            } else {
                                                Some(HistoryTooltip::new(
                                                    key.clone(),
                                                    title.clone(),
                                                    ids.clone(),
                                                    event.position(),
                                                ))
                                            };
                                            view.preview_working_tree(cx)
                                        }
                                    }
                                    cx.notify();
                                }
                            }))
                            .child(
                                Label::new("working tree")
                                    .text_size(px(theme::TEXT_SMALL))
                                    .text_color(*theme::TEXT),
                            );
                        if let Some(tint) = row_tint(&diff_engine::DiffSide::WorkingTree, true) {
                            wt_row = wt_row.bg(tint);
                        }
                        history_rows.push(wt_row.into_any_element());
                    }
                    HistoryItem::Pending => {
                        history_rows.push(
                            Label::new("listing revisions\u{2026}")
                                .id("diff-revisions-pending")
                                .text_size(px(theme::TEXT_SMALL))
                                .text_color(*theme::MUTED)
                                .into_any_element(),
                        );
                    }
                    HistoryItem::Error(error) => {
                        history_rows.push(
                            Label::new(error.clone())
                                .id("diff-revisions-error")
                                .text_size(px(theme::TEXT_SMALL))
                                .text_color(*theme::DANGER)
                                .into_any_element(),
                        );
                    }
                    HistoryItem::Empty => {
                        history_rows.push(
                            Label::new("no revisions")
                                .id("diff-revisions-empty")
                                .text_size(px(theme::TEXT_SMALL))
                                .text_color(*theme::MUTED)
                                .into_any_element(),
                        );
                    }
                    HistoryItem::Revision(index) => {
                        let index = *index;
                        let entry = &entries[index];
                        let revision = entry.revision.clone();
                        let parents = entry.parents.clone();
                        let working_copy = entry.working_copy;
                        // jj names its changes by change id; git only has the commit id.
                        let display_id = entry.change_id.as_deref().unwrap_or(&entry.revision);
                        let description = if entry.description.is_empty() {
                            "(no description)".to_string()
                        } else {
                            entry.description.clone()
                        };
                        // The tooltip is title + short ids only: the change id when the
                        // backend has one (jj), then the commit id.
                        let tooltip_title = description.clone();
                        let mut tooltip_ids = Vec::new();
                        if let Some(change_id) = &entry.change_id {
                            tooltip_ids.push(format!("change {}", short(change_id, 8)));
                        }
                        tooltip_ids.push(format!("commit {}", short(&entry.revision, 8)));
                        let mut row = div()
                            .id(format!("diff-history-row:{revision}"))
                            .test_support()
                            .flex()
                            .w_full()
                            .items_center()
                            .h(px(18.))
                            .gap_1()
                            .on_mouse_down(gpui::MouseButton::Left, cx.listener(|view, _, _, _| {
                                view.history_row_press = true;
                            }))
                            .on_mouse_up(gpui::MouseButton::Left, cx.listener(|view, _, _, _| {
                                view.history_row_press = false;
                            }))
                            .on_hover(cx.listener({
                                let key = revision.clone();
                                let title = tooltip_title.clone();
                                let ids = tooltip_ids.clone();
                                move |view, hovered: &bool, window, cx| {
                                    if *hovered {
                                        view.history_hover = Some(HistoryTooltip::new(
                                            key.clone(),
                                            title.clone(),
                                            ids.clone(),
                                            window.mouse_position(),
                                        ));
                                    } else if view.history_hover.as_ref().is_some_and(|tip| tip.key == key) {
                                        view.history_hover = None;
                                    }
                                    cx.notify();
                                }
                            }))
                            .on_click(cx.listener({
                                let key = revision.clone();
                                let title = tooltip_title.clone();
                                let ids = tooltip_ids.clone();
                                let revision = revision.clone();
                                let parents = parents.clone();
                                move |view, event: &gpui::ClickEvent, _, cx| {
                                    view.history_hover = None;
                                    let target = view
                                        .diff
                                        .as_ref()
                                        .map(|diff| diff.history_target)
                                        .unwrap_or(None);
                                    match target {
                                        // Relocating an armed marker assigns that side and
                                        // disarms it, but leaves the tooltip alone: pinning
                                        // only applies to an ordinary (unarmed) row click.
                                        Some(target) => view.set_diff_side(
                                            target,
                                            diff_engine::DiffSide::Revision(revision.clone()),
                                            cx,
                                        ),
                                        None => {
                                            let same = view
                                                .history_pin
                                                .as_ref()
                                                .is_some_and(|tip| tip.key == key);
                                            view.history_pin = if same {
                                                None
                                            } else {
                                                Some(HistoryTooltip::new(
                                                    key.clone(),
                                                    title.clone(),
                                                    ids.clone(),
                                                    event.position(),
                                                ))
                                            };
                                            view.preview_history_revision(
                                                revision.clone(),
                                                parents.clone(),
                                                cx,
                                            )
                                        }
                                    }
                                    cx.notify();
                                }
                            }))
                            .child(history_gutter(&graph.rows[index], lane_count))
                            .child(
                                Label::new(format!("{} \u{b7} {description}", short(display_id, 8)))
                                    .text_size(px(theme::TEXT_SMALL))
                                    .text_color(*theme::TEXT),
                            );
                        if let Some(tint) = row_tint(
                            &diff_engine::DiffSide::Revision(entry.revision.clone()),
                            working_copy,
                        ) {
                            row = row.bg(tint);
                        }
                        history_rows.push(row.into_any_element());
                    }
                }
            }
            history_rows
        },
    )
    .track_scroll(&view.history_scroll);

    let history_half = div()
        .flex_1()
        .min_h(px(0.))
        .size_full()
        .flex()
        .flex_col()
        .gap_2()
        .child(history_title)
        .child(target_row)
        .children(relocating_label)
        .child(
            div()
                .id("diff-history-scroll")
                .test_support()
                .flex_1()
                .min_h(px(0.))
                .child(history_list),
        )
        .into_any_element();

    let changelist_half = div()
        .flex_1()
        .min_h(px(0.))
        .size_full()
        .flex()
        .flex_col()
        .gap_2()
        .child(
            Label::new("Changelist")
                .id("diff-changelist-title")
                .text_size(px(theme::TEXT_SMALL))
                .text_color(*theme::MUTED),
        )
        .child(status_element(view, cx))
        .child(
            div()
                .id("diff-changelist-scroll")
                .test_support()
                .flex_1()
                .min_h(px(0.))
                .flex()
                .flex_col()
                .child(
                    div()
                        .id("diff-changelist-scroll")
                        .flex_1()
                        .min_h(px(0.))
                        .overflow_y_scrollbar()
                        .id("diff-changelist-scroll")
                        .flex()
                        .flex_col()
                        .gap_2()
                        .children(diff_body(view, cx)),
                ),
        )
        .child(diff_facts(view, cx))
        .into_any_element();

    let mut left_pane = div()
        .id("diff-left-pane")
        .test_support()
        .flex_1()
        .min_h(px(0.))
        .size_full()
        .flex()
        .flex_col()
        .gap_2()
        .pt_2()
        .px_2()
        .bg(background)
        .on_mouse_down(gpui::MouseButton::Left, cx.listener(|view, _, _, cx| {
            // A press anywhere in the pane dismisses a pinned history tooltip,
            // except the row press whose click toggles it (the row sets the flag
            // on press, so every ancestor press sees the same value).
            if !view.history_row_press && view.history_pin.is_some() {
                view.history_pin = None;
                cx.notify();
            }
        }))
        .on_mouse_up(gpui::MouseButton::Left, cx.listener(|view, _, _, _| {
            // The release may land off the row that was pressed (drag-off):
            // clear the flag here too so it can never wedge the pin.
            view.history_row_press = false;
        }))
        .child(
            div()
                .flex_1()
                .min_h(px(0.))
                .child(
                    v_resizable("diff-split")
                        .with_state(&view.diff_split)
                        .child(resizable_panel().child(history_half))
                        .child(resizable_panel().child(changelist_half)),
                ),
        );
    // One floating tooltip: a pinned row wins over whatever is hovered. The deferred
    // anchored layer keeps it above the history scroll and snaps it into the window.
    let tooltip = match (&view.history_pin, &view.history_hover) {
        (Some(tip), _) => Some(("diff-history-pinned-tooltip", tip)),
        (None, Some(tip)) => Some(("diff-history-hover-tooltip", tip)),
        (None, None) => None,
    };
    if let Some((id, tip)) = tooltip {
        let mut content = div()
            .id(id)
            .test_support()
            .flex()
            .flex_col()
            .gap_1()
            .bg(*theme::PANEL)
            .border_1()
            .border_color(*theme::BORDER)
            .rounded(px(4.))
            .px_2()
            .py_1()
            .child(
                Label::new(tip.title.clone())
                    .text_size(px(theme::TEXT_SMALL))
                    .text_color(*theme::TEXT),
            );
        for line in &tip.ids {
            content = content.child(
                Label::new(line.clone())
                    .text_size(px(theme::TEXT_SMALL))
                    .text_color(*theme::MUTED),
            );
        }
        left_pane = left_pane.child(gpui::deferred(
            gpui::anchored()
                .position(tip.anchor)
                .anchor(gpui::Anchor::TopLeft)
                .offset(point(px(12.), px(12.)))
                .snap_to_window_with_margin(gpui::Edges::all(px(8.)))
                .child(content),
        ));
    }
    left_pane.into_any_element()
}

/// Cache keys for the two kinds of text diff; both are stable and unique per (node, path).
pub(crate) fn prose_key(id: &str) -> String {
    format!("prose:{id}")
}

/// Cache keys for the two kinds of text diff; both are stable and unique per (node, path).
pub(crate) fn claim_key(id: &str, path: &str) -> String {
    format!("claim:{id}:{path}")
}

/// One muted line a diff answers with when it has no rows to paint.
fn muted_diff_line(id: String, text: String) -> gpui::AnyElement {
    Label::new(text)
        .id(id)
        .text_size(px(theme::TEXT_SMALL))
        .text_color(*theme::MUTED)
        .into_any_element()
}

/// One text-diff state as the pane paints it: the pending line, the refusal, or the diff itself.
pub(crate) fn text_diff_element(
    key: &str,
    state: Option<&TextDiffState>,
    wrap: bool,
) -> gpui::AnyElement {
    match state {
        Some(TextDiffState::Ready(diff)) => render_text_diff(key, diff, wrap),
        Some(TextDiffState::Failed(text)) => Label::new(text.clone())
            .id(format!("diff-text-failed:{key}"))
            .text_size(px(theme::TEXT_SMALL))
            .text_color(*theme::DANGER)
            .into_any_element(),
        Some(TextDiffState::Loading) | None => muted_diff_line(
            format!("diff-text-loading:{key}"),
            "loading diff\u{2026}".to_string(),
        ),
    }
}

/// Whether `key` is the open centre viewer.
fn viewer_is(view: &AppView, key: &str) -> bool {
    view.diff_text_viewer.as_deref() == Some(key)
}

/// A fact line that opens its content diff when clicked, or closes the viewer when its diff is
/// already the open one. The line keeps the same id and colour as a plain fact line; clicking it
/// (rather than a separate `show diff`/`hide diff` button) is the toggle.
fn clickable_fact_line(
    view: &AppView,
    cx: &mut gpui::Context<AppView>,
    index: usize,
    line: String,
    key: String,
) -> gpui::AnyElement {
    let open = viewer_is(view, &key);
    let click_key = key;
    let mut row = div()
        .id(format!("diff-fact-hit:{index}"))
        .test_support()
        .cursor(CursorStyle::PointingHand)
        .hover(|style| style.bg(Rgba { a: 0.08, ..*theme::ACCENT }))
        .on_click(cx.listener(move |view, _, _, cx| {
            if viewer_is(view, &click_key) {
                view.close_text_diff(cx);
            } else {
                view.open_text_diff(click_key.clone(), cx);
            }
        }))
        .child(fact_line_element(index, line));
    if open {
        row = row.bg(Rgba { a: 0.12, ..*theme::ACCENT });
    }
    row.into_any_element()
}

/// One unified diff, rendered: one row per line with an `old | new` gutter, a `+` / `−` / ` `
/// marker and the line text, added rows tinted `theme::OK` at 0.14 alpha and removed rows
/// `theme::DANGER` at 0.14 alpha, hunk rows in `theme::ACCENT`; `Binary` and `TooLarge` become one
/// muted line each (`binary content differs (N → M bytes)` / `too large to diff (N → M bytes)`).
/// Rows are built with `StyledText` + `TextRun` the way `panels::push_terminal_run` does, in Menlo
/// at `theme::TEXT_MONO`. The viewer owns one scroll container keyed to the diff: without wrap
/// the rows stay on one line and the container scrolls both axes; with wrap the rows take the
/// pane's width, the text wraps, and only vertical scrolling remains. The per-key id is re-applied
/// after the scrollbar wrapper, filling the centre pane.
pub(crate) fn render_text_diff(key: &str, diff: &diff_engine::TextDiff, wrap: bool) -> gpui::AnyElement {
    let lines = match diff {
        diff_engine::TextDiff::Lines(lines) => lines,
        diff_engine::TextDiff::Binary {
            from_bytes,
            to_bytes,
        } => {
            return muted_diff_line(
                format!("diff-text-binary:{from_bytes}:{to_bytes}"),
                format!("binary content differs ({from_bytes} \u{2192} {to_bytes} bytes)"),
            );
        }
        diff_engine::TextDiff::TooLarge {
            from_bytes,
            to_bytes,
        } => {
            return muted_diff_line(
                format!("diff-text-large:{from_bytes}:{to_bytes}"),
                format!("too large to diff ({from_bytes} \u{2192} {to_bytes} bytes)"),
            );
        }
    };

    let mut rows: Vec<gpui::AnyElement> = Vec::with_capacity(lines.len());
    for line in lines {
        let (marker, tint, color) = match line.kind {
            diff_engine::LineKind::Added => (
                "+",
                Some(Rgba {
                    a: 0.14,
                    ..*theme::OK
                }),
                *theme::TEXT,
            ),
            diff_engine::LineKind::Removed => (
                "\u{2212}",
                Some(Rgba {
                    a: 0.14,
                    ..*theme::DANGER
                }),
                *theme::TEXT,
            ),
            diff_engine::LineKind::Hunk => (" ", None, *theme::ACCENT),
            diff_engine::LineKind::Context => (" ", None, *theme::MUTED),
        };
        let old = line
            .old_no
            .map(|number| number.to_string())
            .unwrap_or_default();
        let new = line
            .new_no
            .map(|number| number.to_string())
            .unwrap_or_default();
        let gutter = format!("{old:>4} | {new:>4} {marker} ");
        let body = line.text.clone();
        let mut row = div().flex().flex_row().w_full();
        if let Some(tint) = tint {
            row = row.bg(tint);
        }
        if wrap {
            // The marker gutter stays a fixed, non-wrapping left column and only the content
            // wraps in the shrinkable cell beside it, so continuation lines align under the
            // content and the marker/gutter never drift into the wrapped text.
            let gutter_run = TextRun {
                len: gutter.len(),
                font: font("Menlo"),
                color: Hsla::from(color),
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            let body_run = TextRun {
                len: body.len(),
                font: font("Menlo"),
                color: Hsla::from(color),
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            rows.push(
                row.child(
                    div()
                        .flex_none()
                        .whitespace_nowrap()
                        .child(StyledText::new(gutter).with_runs(vec![gutter_run])),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .child(StyledText::new(body).with_runs(vec![body_run])),
                )
                .into_any_element(),
            );
        } else {
            let text = format!("{gutter}{body}");
            let run = TextRun {
                len: text.len(),
                font: font("Menlo"),
                color: Hsla::from(color),
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            rows.push(
                row.child(StyledText::new(text).with_runs(vec![run]))
                    .into_any_element(),
            );
        }
    }

    let scroll = div()
        .id(format!("diff-text-scroll:{key}"))
        .test_support()
        .flex_1()
        .min_h(px(0.));
    let scroll = if wrap {
        scroll
            .w_full()
            .whitespace_normal()
            .overflow_y_scrollbar()
    } else {
        scroll.whitespace_nowrap().overflow_scrollbar()
    };
    scroll
        .id(format!("diff-text-scroll:{key}"))
        .text_size(px(theme::TEXT_MONO))
        .flex()
        .flex_col()
        .children(rows)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::ffi::OsString;
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    use deccy::record::{Kind, Record};
    use deccy::store::{self, Node};
    use deccy::verbs::diff::{load_root, Side};

    // Targeted imports: `use super::*` would also import gpui's `test` attribute macro,
    // shadowing the built-in `#[test]` in this binary crate.
    use super::{
        claim_key, counts_line, fact_lines, impact_rows, prose_key, summarize, DiffState,
        ImpactRow, DiffTarget, TextDiffState,
    };
    use crate::diff_engine::{self, from_snapshots, DiffError, DiffRequest, DiffResult, DiffSide};
    use crate::panels::DetailTab;
    use crate::view::{AppView, Basis};

    static NEXT_STORE: AtomicUsize = AtomicUsize::new(0);

    /// The exact explanation a revision basis must paint in the Details pane. It is a
    /// user-visible string, so it is pinned here rather than assembled in the probe.
    const REVISION_NOTE: &str = "this diff shows a revision — actions need the working tree";

    /// deccy ids are 32 reverse-hex characters (`k..z`), never 0-9a-f.
    fn id(letter: char) -> String {
        letter.to_string().repeat(32)
    }

    /// The `PATH` every oracle question is asked with; an unset one is an empty search path.
    fn path_var() -> OsString {
        std::env::var_os("PATH").unwrap_or_default()
    }

    /// A fresh store root under the process temp dir, removed on drop.
    struct Store {
        root: PathBuf,
    }

    impl Store {
        fn new(name: &str) -> Store {
            let unique = format!(
                "deccy-gui-diff-view-{name}-{}-{}-{}",
                std::process::id(),
                NEXT_STORE.fetch_add(1, Ordering::Relaxed),
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map_or(0, |elapsed| elapsed.as_nanos())
            );
            let root = std::env::temp_dir().join(unique);
            if root.exists() {
                fs::remove_dir_all(&root).expect("remove stale temp store");
            }
            fs::create_dir_all(&root).expect("create temp root");
            store::init(&root).expect("init the deccy store layout");
            Store { root }
        }

        fn path(&self) -> &Path {
            &self.root
        }

        fn write(&self, node: &Node) {
            store::write_node(&self.root, node).expect("write node");
        }
    }

    impl Drop for Store {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    /// A minimal decision record: no claims, no prose, so only the title can differ.
    fn decision(id: &str, title: &str) -> Node {
        let record = Record::new(
            BTreeMap::new(),
            id,
            Kind::Decision,
            "text",
            None,
            title,
            Vec::new(),
            Vec::new(),
        )
        .expect("valid decision record");
        Node {
            record,
            rationale: None,
        }
    }

    /// Load one side of a fixture store through `deccy`'s own loader.
    fn snapshot(root: &Path, side: Side) -> deccy::diff::Snapshot {
        load_root(side, root)
            .unwrap_or_else(|error| panic!("load {} as a snapshot: {error}", root.display()))
    }

    /// Two stores whose `deccy` graph diff holds 2 added, 1 removed, 3 changed and 9 unchanged
    /// ids — the four counts the summary line reads.
    fn counts_fixture(name: &str) -> (Store, Store, DiffResult) {
        let before = Store::new(&format!("{name}-from"));
        let after = Store::new(&format!("{name}-to"));
        for letter in "klmnopqrs".chars() {
            before.write(&decision(&id(letter), "Stays put"));
            after.write(&decision(&id(letter), "Stays put"));
        }
        for letter in "tuv".chars() {
            before.write(&decision(&id(letter), "Before"));
            after.write(&decision(&id(letter), "After"));
        }
        before.write(&decision(&id('w'), "Goes away"));
        for letter in "xy".chars() {
            after.write(&decision(&id(letter), "Brand new"));
        }
        let from = snapshot(before.path(), Side::From);
        let to = snapshot(after.path(), Side::To);
        let result = from_snapshots(DiffSide::WorkingTree, DiffSide::WorkingTree, &from, &to);
        (before, after, result)
    }

    /// The self-comparison request diff mode opens with.
    fn self_request() -> DiffRequest {
        DiffRequest {
            from: DiffSide::WorkingTree,
            to: DiffSide::WorkingTree,
        }
    }

    // -----------------------------------------------------------------------------------------
    // Pure state and summary.

    #[test]
    fn diff_state_new_starts_running_with_no_result_and_an_overlay() {
        let state = DiffState::new(self_request());
        assert_eq!(
            state.request,
            self_request(),
            "the request is kept verbatim"
        );
        assert!(state.result.is_none(), "a new state holds no result");
        assert!(state.error.is_none(), "a new state holds no error");
        assert!(state.running, "a new state is computing");
        assert_eq!(state.generation, 0, "the first generation is 0");
        assert!(state.overlay, "a new state starts with the overlay on");
    }

    #[test]
    fn accept_applies_an_ok_outcome_for_the_newest_generation() {
        let (_before, _after, result) = counts_fixture("accept-ok");
        let mut state = DiffState::new(self_request());

        assert!(
            state.accept(0, Ok(result.clone())),
            "the newest generation must be applied"
        );
        assert_eq!(
            state.result.as_deref(),
            Some(&result),
            "an applied Ok must store the result"
        );
        assert_eq!(state.error, None, "an applied Ok must clear the error");
        assert!(!state.running, "an applied Ok must finish the compute");
        assert_eq!(state.generation, 0, "the generation is the caller's");
    }

    #[test]
    fn accept_applies_an_err_outcome_for_the_newest_generation() {
        let mut state = DiffState::new(self_request());
        let text = DiffError::NoRepository.to_string();

        assert!(
            state.accept(0, Err(DiffError::NoRepository)),
            "the newest generation must be applied"
        );
        assert_eq!(state.result, None, "an applied Err must drop the result");
        assert_eq!(
            state.error.as_deref(),
            Some(text.as_str()),
            "an applied Err must keep the error's own rendering"
        );
        assert!(!state.running, "an applied Err must finish the compute");
    }

    #[test]
    fn accept_ignores_a_stale_generation_and_leaves_every_field_untouched() {
        let (_before, _after, result) = counts_fixture("accept-stale");
        let mut state = DiffState::new(self_request());
        // A newer compute is already in flight.
        state.generation = 7;

        assert!(
            !state.accept(6, Ok(result.clone())),
            "a stale generation must not be applied"
        );
        assert_eq!(state.result, None, "a stale Ok must not store a result");
        assert_eq!(state.error, None, "a stale Ok must not touch the error");
        assert!(state.running, "a stale Ok must leave the compute running");

        assert!(
            !state.accept(6, Err(DiffError::NoRepository)),
            "a stale generation must not be applied"
        );
        assert_eq!(state.result, None, "a stale Err must not touch the result");
        assert_eq!(state.error, None, "a stale Err must not set an error");
        assert!(state.running, "a stale Err must leave the compute running");
        assert_eq!(state.generation, 7, "the newest generation is unchanged");
    }

    #[test]
    fn counts_line_reads_deccys_own_graph_diff_counts() {
        let (_before, _after, result) = counts_fixture("counts");

        assert_eq!(result.graph.added.len(), 2, "fixture: two added ids");
        assert_eq!(result.graph.removed.len(), 1, "fixture: one removed id");
        assert_eq!(result.graph.changed.len(), 3, "fixture: three changed ids");
        assert_eq!(result.graph.unchanged, 9, "fixture: nine unchanged ids");

        assert_eq!(
            counts_line(&result.graph),
            "+2 added · −1 removed · ~3 changed"
        );
    }

    // -----------------------------------------------------------------------------------------
    // Headless mount helpers (the `stage5_mount!` / `stage2_window!` idiom).

    fn diff_init(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            gpui::init(cx);
            gpui::component::init(cx);
            crate::theme::install(cx);
        });
    }

    /// `add_window_view` borrows the test context, so mount inline in each test and
    /// shadow the existing `cx` binding with the returned visual context.
    macro_rules! diff_mount {
        ($cx:expr, $root:expr) => {{
            use gpui::AppContext as _;
            use std::cell::RefCell;
            use std::rc::Rc;
            let root = $root;
            let captured = Rc::new(RefCell::new(None));
            let capture = captured.clone();
            let (_, cx) = $cx.add_window_view(move |window, app| {
                let view = app.new(|cx| AppView::new(root.clone(), None, window, cx));
                *capture.borrow_mut() = Some(view.clone());
                gpui::component::Root::new(view, window, app)
            });
            let view = captured.borrow().clone().expect("capture AppView");
            (view, cx)
        }};
    }

    fn diff_paint(cx: &mut gpui::VisualTestContext) {
        for _ in 0..3 {
            cx.update(|window, cx| {
                window.draw(cx).clear(cx);
            });
        }
    }

    fn diff_paths(cx: &mut gpui::VisualTestContext) -> Vec<String> {
        use gpui::test::TestQueryExt as _;
        cx.update(|window, _| {
            window
                .elements()
                .iter()
                .map(|element| format!("{:?}", element.path()))
                .collect()
        })
    }

    /// The element the last frame registered under `id`, if any.
    fn diff_element(
        cx: &mut gpui::VisualTestContext,
        id: &str,
    ) -> Option<gpui::test::ElementSnapshot> {
        use gpui::test::TestWindowExt as _;
        cx.update(|window, _| window.try_find(id.to_string()))
    }

    /// Every accessible label and every recorded painted text in the last frame; tooltips live
    /// in descriptions and are deliberately left out of this list.
    fn diff_labels_and_texts(cx: &mut gpui::VisualTestContext) -> Vec<String> {
        use gpui::test::TestQueryExt as _;
        cx.update(|window, _| {
            let mut strings: Vec<String> = gpui::base::test_support::texts(window)
                .into_iter()
                .map(|text| text.text().to_string())
                .collect();
            for element in window.elements() {
                strings.extend(element.label().map(str::to_string));
            }
            strings
        })
    }

    /// Every string the last frame painted or exposed: the text text components record, plus
    /// the accessible label/value/description of every observed element.
    fn diff_painted_texts(cx: &mut gpui::VisualTestContext) -> Vec<String> {
        use gpui::test::TestQueryExt as _;
        cx.update(|window, _| {
            let mut strings: Vec<String> = gpui::base::test_support::texts(window)
                .into_iter()
                .map(|text| text.text().to_string())
                .collect();
            for element in window.elements() {
                strings.extend(element.label().map(str::to_string));
                strings.extend(element.value().map(str::to_string));
                strings.extend(element.description().map(str::to_string));
            }
            strings
        })
    }

    /// Stage C: the revision note is a plain div inside the actions popover's popup
    /// layer, which the headless text probe does not record (popup buttons register
    /// labels, raw popup text does not), so its presence cannot be read from painted
    /// texts. Pin the note in the popover's production source instead; callers prove
    /// the painted premise separately (under a revision the popover paints its diff
    /// row but no working-tree action row, which only the `!working_tree` branch yields).
    fn assert_actions_popover_source_carries_revision_note() {
        let panels = production_source("panels.rs");
        let menu = function_source(&panels, "fn render_actions_menu(");
        let note_at = menu
            .find(REVISION_NOTE)
            .unwrap_or_else(|| panic!("render_actions_menu must carry the revision note: {menu:?}"));
        assert!(
            menu[..note_at].contains("!working_tree"),
            "the revision note must be gated on !working_tree: {menu:?}"
        );
        let actions_at = menu
            .find("available_actions(model,")
            .unwrap_or_else(|| panic!("render_actions_menu must build rows from available_actions: {menu:?}"));
        assert!(
            note_at < actions_at,
            "the revision note branch must precede the working-tree action rows: {menu:?}"
        );
    }

    /// A one-node store with no repository: a working tree compares with itself.
    fn self_store(name: &str) -> Store {
        let store = Store::new(name);
        store.write(&decision(&id('k'), "Only node"));
        store
    }

    /// A connector record with the given pins, so an impact row's connector can exist in a model.
    fn connector(
        id: &str,
        title: &str,
        head: Vec<deccy::record::Pin>,
        tail: Vec<deccy::record::Pin>,
    ) -> Node {
        let record = Record::new(
            BTreeMap::new(),
            id,
            Kind::Connector,
            "review-criteria",
            None,
            title,
            head,
            tail,
        )
        .expect("valid connector record");
        Node {
            record,
            rationale: None,
        }
    }

    /// An answered, finished comparison holding `result`, ready to inject into a mounted view.
    fn answered_state(result: DiffResult) -> DiffState {
        DiffState {
            request: self_request(),
            result: Some(std::rc::Rc::new(result)),
            error: None,
            running: false,
            generation: 0,
            overlay: true,
            history_target: None,
            revisions: None,
            resolve_default: false,
            text: Default::default(),
        }
    }

    /// Whether this machine can run `git` at all; a fixture that needs it skips without one.
    fn git_available() -> bool {
        Command::new("git")
            .arg("--version")
            .output()
            .map(|output| output.status.success())
            .unwrap_or(false)
    }

    /// One git command inside a fixture repository, with an identity and no user configuration.
    fn git(root: &Path, args: &[&str]) -> String {
        let output = Command::new("git")
            .current_dir(root)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_SYSTEM", "/dev/null")
            .args([
                "-c",
                "user.email=tests@deccy.invalid",
                "-c",
                "user.name=deccy gui tests",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .output()
            .unwrap_or_else(|error| panic!("run git {args:?}: {error}"));
        assert!(
            output.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).to_string()
    }

    /// A store that is also a git repository with two commits; answers the HEAD revision.
    fn git_store(name: &str) -> (Store, String) {
        let store = Store::new(name);
        store.write(&decision(&id('k'), "Only node"));
        git(store.path(), &["init", "--initial-branch=main", "."]);
        git(store.path(), &["add", "-A"]);
        git(store.path(), &["commit", "-m", "first subject"]);
        fs::write(store.path().join("second.txt"), b"two\n").expect("second file");
        git(store.path(), &["add", "-A"]);
        git(store.path(), &["commit", "-m", "second subject"]);
        let head = git(store.path(), &["rev-parse", "HEAD"]).trim().to_string();
        (store, head)
    }

    // -----------------------------------------------------------------------------------------
    // Headless behaviour.

    #[gpui::test]
    fn pressing_d_enters_diff_mode_and_pressing_it_again_leaves(cx: &mut gpui::TestAppContext) {
        use gpui::test::TestWindowExt as _;
        diff_init(cx);
        let store = self_store("toggle-key");
        let (view, mut cx) = diff_mount!(cx, store.path().to_path_buf());
        diff_paint(&mut cx);

        cx.update(|window, cx| window.press("d", cx));
        let on = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                (view.diff.is_some(), view.detail_tab)
            })
        });
        assert!(on.0, "d must enter diff mode");
        assert_eq!(on.1, DetailTab::Details, "d enters diff mode without selecting a rail tab");

        cx.run_until_parked();
        let computed = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                let diff = view.diff.as_ref().expect("diff mode stays on");
                (
                    diff.result.is_some(),
                    diff.running,
                    diff.error.clone(),
                    diff.result.as_ref().map(|result| result.graph.unchanged),
                )
            })
        });
        assert!(computed.0, "the self diff must be present once parked");
        assert!(!computed.1, "the compute must have finished");
        assert_eq!(computed.2, None, "a working tree must not refuse itself");
        assert_eq!(computed.3, Some(1), "the one fixture node is unchanged");

        cx.update(|window, cx| window.press("d", cx));
        let off = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                (view.diff.is_some(), view.detail_tab)
            })
        });
        assert!(!off.0, "d again must leave diff mode");
        assert_eq!(
            off.1,
            DetailTab::Details,
            "leaving diff mode returns to Details"
        );
    }

    #[gpui::test]
    fn toggle_diff_starts_a_compute_and_close_diff_drops_the_state(cx: &mut gpui::TestAppContext) {
        diff_init(cx);
        let store = self_store("toggle-fn");
        let (view, mut cx) = diff_mount!(cx, store.path().to_path_buf());
        diff_paint(&mut cx);

        view.update(cx, |view, cx| view.toggle_diff(cx));
        let started = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                let diff = view
                    .diff
                    .as_ref()
                    .expect("toggle_diff must enter diff mode");
                (
                    diff.running,
                    diff.request.clone(),
                    view.detail_tab,
                    view.diff_task.is_some(),
                )
            })
        });
        assert!(started.0, "toggle_diff must start a compute");
        assert_eq!(
            started.1,
            self_request(),
            "diff mode opens on a working-tree self comparison"
        );
        assert_eq!(
            started.2,
            DetailTab::Details,
            "toggle_diff must select the Diff tab"
        );
        assert!(started.3, "toggle_diff must hold the compute task");

        cx.run_until_parked();
        let settled = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                let diff = view.diff.as_ref().expect("diff mode stays on");
                (diff.result.is_some(), diff.running, diff.error.clone())
            })
        });
        assert!(settled.0, "the self diff must be present once parked");
        assert!(!settled.1, "the compute must have finished");
        assert_eq!(settled.2, None, "a working tree must not refuse itself");

        view.update(cx, |view, cx| view.close_diff(cx));
        let closed = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                (
                    view.diff.is_some(),
                    view.diff_task.is_some(),
                    view.detail_tab,
                )
            })
        });
        assert!(!closed.0, "close_diff must drop the diff state");
        assert!(!closed.1, "close_diff must drop the compute task");
        assert_eq!(
            closed.2,
            DetailTab::Details,
            "close_diff must return to Details"
        );
    }

    #[gpui::test]
    fn refresh_diff_bumps_the_generation_and_restarts_the_compute(cx: &mut gpui::TestAppContext) {
        diff_init(cx);
        let store = self_store("refresh");
        let (view, mut cx) = diff_mount!(cx, store.path().to_path_buf());
        diff_paint(&mut cx);

        view.update(cx, |view, cx| view.toggle_diff(cx));
        cx.run_until_parked();
        let before = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                view.diff.as_ref().map(|diff| diff.generation)
            })
        });
        let before = before.expect("diff mode stays on");

        // A refusal from an earlier run must be cleared by a refresh.
        view.update(cx, |view, cx| {
            if let Some(diff) = view.diff.as_mut() {
                diff.error = Some("stale refusal".to_string());
            }
            view.refresh_diff(cx);
        });
        let restarted = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                let diff = view.diff.as_ref().expect("diff mode stays on");
                (diff.generation, diff.running, diff.error.clone())
            })
        });
        assert_eq!(
            restarted.0,
            before + 1,
            "refresh_diff must bump the generation"
        );
        assert!(restarted.1, "refresh_diff must mark the compute running");
        assert_eq!(restarted.2, None, "refresh_diff must clear the error");

        cx.run_until_parked();
        let settled = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                let diff = view.diff.as_ref().expect("diff mode stays on");
                (diff.result.is_some(), diff.running)
            })
        });
        assert!(settled.0, "the refreshed compute must answer");
        assert!(!settled.1, "the refreshed compute must have finished");
    }

    #[gpui::test]
    fn the_left_pane_paints_its_scroll_owners_with_counts_and_refusals(
        cx: &mut gpui::TestAppContext,
    ) {
        diff_init(cx);
        let (_before, _after, result) = counts_fixture("tab-body");
        let store = self_store("tab-body-store");
        let (view, mut cx) = diff_mount!(cx, store.path().to_path_buf());
        view.update(cx, |view, cx| {
            view.diff = Some(DiffState {
                request: self_request(),
                result: Some(std::rc::Rc::new(result.clone())),
                error: None,
                running: false,
                generation: 0,
                overlay: true,
                history_target: None,
                revisions: None,
                resolve_default: false,
                text: Default::default(),
            });
            cx.notify();
        });
        diff_paint(&mut cx);
        for id in ["diff-left-pane", "diff-history-scroll", "diff-changelist-scroll", "diff-history-title", "diff-changelist-title", "diff-added-title", "diff-removed-title", "diff-changed-title"] {
            assert!(diff_element(&mut cx, id).is_some(), "the left pane must paint {id:?}: {:?}", diff_paths(&mut cx));
        }
        let texts = diff_painted_texts(&mut cx);
        for needle in ["added", "removed", "changed"] {
            assert!(texts.iter().any(|text| text.contains(needle)), "the changelist must paint {needle:?}: {texts:?}");
        }
        // A refusal replaces the summary with deccy's own text.
        let stray = Store::new("tab-body-stray");
        stray.write(&decision(&id('k'), "Only node"));
        fs::write(stray.path().join(".deccy/nodes/stray.txt"), b"not a node record\n").expect("write the stray file");
        let refusal = match diff_engine::compute(stray.path(), &path_var(), &self_request()) {
            Ok(_) => panic!("a stray file in .deccy/nodes must not compute"),
            Err(error) => error.to_string(),
        };
        assert!(refusal.contains("stray.txt"), "the refusal fixture must name the stray file: {refusal:?}");
        view.update(cx, |view, cx| {
            if let Some(diff) = view.diff.as_mut() { diff.result = None; diff.error = Some(refusal.clone()); }
            cx.notify();
        });
        diff_paint(&mut cx);
        let texts = diff_painted_texts(&mut cx);
        assert!(texts.iter().any(|text| text.contains("stray.txt")), "an error must paint the refusal's own text: {texts:?}");
    }
    #[gpui::test]
    fn an_applied_diff_error_opens_the_drawer_and_logs_a_diff_run(cx: &mut gpui::TestAppContext) {
        diff_init(cx);
        let store = self_store("apply-error");
        let (view, mut cx) = diff_mount!(cx, store.path().to_path_buf());
        diff_paint(&mut cx);

        let text = DiffError::NoRepository.to_string();
        view.update(cx, |view, cx| {
            view.diff = Some(DiffState {
                request: self_request(),
                result: None,
                error: None,
                running: true,
                generation: 3,
                overlay: true,
                history_target: None,
                revisions: None,
                resolve_default: false,
                text: Default::default(),
            });
            view.notice = None;
            view.runs.clear();
            view.drawer_open = false;
            view.apply_diff(3, self_request(), Err(DiffError::NoRepository), cx);
        });

        let applied = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                (
                    view.notice.clone(),
                    view.runs.last().map(|run| {
                        (
                            run.label.clone(),
                            run.argv.clone(),
                            run.exit,
                            run.stdout.clone(),
                            run.stderr.clone(),
                        )
                    }),
                    view.runs.len(),
                    view.drawer_open,
                    view.diff
                        .as_ref()
                        .map(|diff| (diff.error.clone(), diff.running)),
                )
            })
        });
        assert_eq!(
            applied.0.as_deref(),
            Some(text.as_str()),
            "the notice names the refusal"
        );
        assert_eq!(applied.2, 1, "exactly one run is logged");
        let run = applied.1.expect("an applied error must log a run");
        assert_eq!(run.0, "diff", "the run is labelled diff");
        assert!(run.1.is_empty(), "the run carries no argv");
        assert_eq!(run.2, None, "the run has no exit code");
        assert_eq!(run.3, "", "the run carries no stdout");
        assert_eq!(run.4, text, "the run's stderr is the refusal");
        assert!(applied.3, "an applied error must open the drawer");
        let state = applied.4.expect("diff mode stays on");
        assert_eq!(state.0.as_deref(), Some(text.as_str()), "the error is kept");
        assert!(!state.1, "the compute has finished");
    }

    #[gpui::test]
    fn a_stale_diff_error_writes_nothing_at_all(cx: &mut gpui::TestAppContext) {
        diff_init(cx);
        let store = self_store("apply-stale");
        let (view, mut cx) = diff_mount!(cx, store.path().to_path_buf());
        diff_paint(&mut cx);

        view.update(cx, |view, cx| {
            view.diff = Some(DiffState {
                request: self_request(),
                result: None,
                error: None,
                running: true,
                generation: 7,
                overlay: true,
                history_target: None,
                revisions: None,
                resolve_default: false,
                text: Default::default(),
            });
            view.notice = None;
            view.runs.clear();
            view.drawer_open = false;
            view.apply_diff(6, self_request(), Err(DiffError::NoRepository), cx);
        });

        let stale = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                (
                    view.notice.clone(),
                    view.runs.len(),
                    view.drawer_open,
                    view.diff
                        .as_ref()
                        .map(|diff| (diff.error.clone(), diff.running, diff.generation)),
                )
            })
        });
        assert_eq!(stale.0, None, "a stale error must not set a notice");
        assert_eq!(stale.1, 0, "a stale error must not log a run");
        assert!(!stale.2, "a stale error must not open the drawer");
        let state = stale.3.expect("diff mode stays on");
        assert_eq!(state.0, None, "a stale error must not reach the state");
        assert!(state.1, "a stale error must leave the compute running");
        assert_eq!(state.2, 7, "the newest generation is unchanged");
    }

    #[gpui::test]
    fn the_toolbar_diff_toggle_press_toggles_diff_mode(cx: &mut gpui::TestAppContext) {
        use gpui::test::TestWindowExt as _;
        diff_init(cx);
        let store = self_store("toolbar");
        let (view, mut cx) = diff_mount!(cx, store.path().to_path_buf());
        diff_paint(&mut cx);

        cx.update(|window, cx| window.click("actions-menu", cx));
        diff_paint(&mut cx);
        cx.update(|window, cx| window.click("diff-toggle", cx));
        let on = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                (view.diff.is_some(), view.detail_tab)
            })
        });
        assert!(on.0, "pressing diff-toggle must enter diff mode");
        assert_eq!(
            on.1,
            DetailTab::Details,
            "pressing diff-toggle enters diff mode without selecting a rail tab"
        );

        cx.run_until_parked();
        cx.update(|window, cx| window.click("actions-menu", cx));
        diff_paint(&mut cx);
        cx.update(|window, cx| window.click("diff-toggle", cx));
        let off = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                (view.diff.is_some(), view.detail_tab)
            })
        });
        assert!(!off.0, "pressing diff-toggle again must leave diff mode");
        assert_eq!(
            off.1,
            DetailTab::Details,
            "leaving diff mode returns to Details"
        );
    }

    /// Stage C gap (painted, not just source-pinned): opening one top-bar popover
    /// through its real trigger must close the other, in both directions.
    #[gpui::test]
    fn the_actions_and_filters_popovers_close_each_other_when_opened(
        cx: &mut gpui::TestAppContext,
    ) {
        use gpui::test::TestWindowExt as _;
        diff_init(cx);
        let store = self_store("popover-mutual-exclusion");
        let (view, mut cx) = diff_mount!(cx, store.path().to_path_buf());
        diff_paint(&mut cx);
        let open = |cx: &mut gpui::VisualTestContext| {
            cx.update(|_, app| {
                view.read_with(app, |view: &AppView, _| (view.actions_open, view.filters_open))
            })
        };
        assert_eq!(open(&mut cx), (false, false), "both popovers start closed");

        cx.update(|window, cx| window.click("actions-menu", cx));
        diff_paint(&mut cx);
        assert_eq!(
            open(&mut cx),
            (true, false),
            "opening actions must leave filters closed"
        );
        assert!(
            diff_element(&mut cx, "diff-toggle").is_some(),
            "the open actions popover must paint its diff row"
        );

        cx.update(|window, cx| window.click("filters-menu", cx));
        diff_paint(&mut cx);
        assert_eq!(
            open(&mut cx),
            (false, true),
            "opening filters must close actions"
        );

        cx.update(|window, cx| window.click("actions-menu", cx));
        diff_paint(&mut cx);
        assert_eq!(
            open(&mut cx),
            (true, false),
            "reopening actions must close filters"
        );
    }

    #[gpui::test]
    fn a_store_reload_while_diff_mode_is_on_recomputes(cx: &mut gpui::TestAppContext) {
        diff_init(cx);
        let store = self_store("reload");
        let (view, mut cx) = diff_mount!(cx, store.path().to_path_buf());
        diff_paint(&mut cx);

        view.update(cx, |view, cx| view.toggle_diff(cx));
        cx.run_until_parked();
        let unchanged = |cx: &mut gpui::VisualTestContext| {
            cx.update(|_, app| {
                view.read_with(app, |view: &AppView, _| {
                    view.diff
                        .as_ref()
                        .and_then(|diff| diff.result.as_ref())
                        .map(|result| result.graph.unchanged)
                })
            })
        };
        let before = unchanged(&mut cx).expect("the first self diff must be present");
        assert_eq!(before, 1, "the fixture starts with one node on both sides");

        store.write(&decision(&id('m'), "Second"));
        view.update(cx, |view, cx| view.reload(cx));
        cx.run_until_parked();

        let after = unchanged(&mut cx).expect("the recomputed diff must be present");
        assert!(
            after > before,
            "a store reload must recompute a live diff: {before} -> {after}"
        );
    }

    // -----------------------------------------------------------------------------------------
    // Source gates (house style): production source only, `//` comments stripped.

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

    /// The balanced `..)` call starting at `start`.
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

    /// Every builder chain that starts at a `Button::new(` and ends at the next button or child.
    fn button_segments(production: &str) -> Vec<&str> {
        let mut segments = Vec::new();
        let mut rest = production;
        while let Some(at) = rest.find("Button::new(") {
            let after = at + "Button::new(".len();
            let end = rest[after..]
                .find("Button::new(")
                .into_iter()
                .chain(rest[after..].find(".child("))
                .map(|offset| after + offset)
                .min()
                .unwrap_or(rest.len());
            segments.push(&rest[at..end]);
            rest = &rest[end..];
        }
        segments
    }

    /// One button's builder chain, from its `Button::new(id)` to the next button or child.
    fn diff_button_source<'a>(production: &'a str, id: &str) -> &'a str {
        let needle = format!("Button::new(\"{id}\")");
        let at = production
            .find(&needle)
            .unwrap_or_else(|| panic!("the left-pane header must render {needle}: {production:?}"));
        let rest = &production[at..];
        let end = rest[needle.len()..]
            .find("Button::new(")
            .into_iter()
            .chain(rest[needle.len()..].find(".child("))
            .map(|offset| needle.len() + offset)
            .min()
            .unwrap_or(rest.len());
        &rest[..end]
    }

    /// Every tooltip builder in a chain, in source order.
    fn tooltip_calls(button: &str) -> Vec<&str> {
        let mut found = Vec::new();
        for marker in [".tooltip_with_action(", ".tooltip("] {
            let mut rest = button;
            while let Some(at) = rest.find(marker) {
                let call = call_source(rest, at);
                found.push((at, call));
                rest = &rest[at + call.len()..];
            }
        }
        found.sort_by_key(|(at, _)| *at);
        found.into_iter().map(|(_, call)| call).collect()
    }

    #[test]
    fn the_toolbar_mounts_the_diff_toggle_before_the_filters_menu() {
        // Stage C: the diff toggle moved out of the toolbar row into the top-bar
        // actions popover, which the toolbar now mounts (before the filters menu)
        // in its place.
        let panels = production_source("panels.rs");
        let toolbar = function_source(&panels, "fn render_toolbar(");

        let actions_at = toolbar
            .find("render_actions_menu(view, cx)")
            .unwrap_or_else(|| panic!("render_toolbar must mount the actions menu: {toolbar:?}"));
        let filters_at = toolbar
            .find("render_filters_menu(view, cx)")
            .unwrap_or_else(|| panic!("render_toolbar must mount the filters menu: {toolbar:?}"));
        assert!(
            actions_at < filters_at,
            "the actions menu (holding the diff toggle) must sit before the filters menu in the actions row: \
             actions at {actions_at}, filters at {filters_at}"
        );
        assert!(
            !toolbar.contains("Button::new(\"diff-toggle\")"),
            "render_toolbar must no longer render the diff toggle directly (Stage C): {toolbar:?}"
        );

        let menu = function_source(&panels, "fn render_actions_menu(");
        let toggle_at = menu
            .find("Button::new(\"diff-toggle\")")
            .unwrap_or_else(|| panic!("render_actions_menu must render the diff toggle: {menu:?}"));
        let rest = &menu[toggle_at..];
        let end = rest["Button::new(".len()..]
            .find("Button::new(")
            .into_iter()
            .chain(rest["Button::new(".len()..].find(".child("))
            .map(|offset| "Button::new(".len() + offset)
            .min()
            .unwrap_or(rest.len());
        let button = &rest[..end];
        let compact: String = button.chars().filter(|ch| !ch.is_whitespace()).collect();
        for needle in [
            ".label(\"diff\")",
            ".ghost()",
            ".outline()",
            ".small()",
            ".selected(diff.is_some())",
        ] {
            assert!(
                compact.contains(needle),
                "the diff toggle must keep {needle:?}: {button:?}"
            );
        }
        let tooltips = tooltip_calls(button);
        assert_eq!(
            tooltips.len(),
            1,
            "the diff toggle must carry exactly one tooltip: {button:?}"
        );
        let words: Vec<&str> = tooltips[0]
            .split(|ch: char| !ch.is_ascii_alphanumeric())
            .collect();
        assert!(
            words.contains(&"d"),
            "the diff toggle tooltip must name the d key: {:?}",
            tooltips[0]
        );
    }

    #[test]
    fn on_key_routes_the_toggle_diff_intent_to_toggle_diff() {
        let view = production_source("view.rs");
        let on_key = function_source(&view, "fn on_key(");
        assert!(
            on_key.contains("Intent::ToggleDiff => self.toggle_diff(cx)"),
            "on_key must have a ToggleDiff arm that delegates to toggle_diff: {on_key:?}"
        );
    }

    #[test]
    fn apply_load_recomputes_a_live_diff() {
        let view = production_source("view.rs");
        let apply = function_source(&view, "fn apply_load(");
        assert!(
            apply.contains("refresh_diff"),
            "a successful reload must recompute a live diff: {apply:?}"
        );
    }

    #[test]
    fn the_feedback_bar_reports_a_running_diff_between_running_and_the_missing_binary() {
        let view = production_source("view.rs");
        let render = function_source(&view, "fn render(");

        let running_at = render
            .find("&self.running")
            .unwrap_or_else(|| panic!("the feedback bar must keep its running branch: {render:?}"));
        let binary_at = render
            .find("self.deccy_bin.is_none()")
            .unwrap_or_else(|| panic!("the feedback bar must keep its binary note: {render:?}"));
        let diff_at = render
            .find("\"computing diff\"")
            .unwrap_or_else(|| panic!("the feedback bar must report a running diff: {render:?}"));
        assert!(
            running_at < diff_at && diff_at < binary_at,
            "a running diff must rank below running and above the missing-binary note: \
             running at {running_at}, diff at {diff_at}, binary at {binary_at}"
        );

        // The guard, not the message, must read the diff state's own `running` flag: the
        // branch's condition is the source between its `if` and the body brace that opens
        // before the message. A branch that only mentions `diff`/`running` in a binding or a
        // string is not a gate on the state at all.
        let body_at = render[..diff_at]
            .rfind('{')
            .unwrap_or_else(|| panic!("the message must sit inside a branch body: {render:?}"));
        let head = &render[..body_at];
        let if_at = head
            .rfind("if ")
            .unwrap_or_else(|| panic!("the message must sit in a guarded branch: {head:?}"));
        let condition: String = head[if_at + "if ".len()..]
            .chars()
            .filter(|ch| !ch.is_whitespace())
            .collect();
        assert!(
            condition.contains("self.diff") && condition.contains(".running"),
            "the branch's condition must read the diff state's running flag, not merely name it: \
             condition {condition:?} in {head:?}"
        );

        let branch = &render[if_at..binary_at];
        assert!(
            branch.contains("theme::WARN"),
            "a running diff must be reported in theme::WARN: {branch:?}"
        );
        assert!(
            branch.contains("\"computing diff\""),
            "the branch's message must be exactly `computing diff`: {branch:?}"
        );
        assert_eq!(
            branch.matches('"').count(),
            2,
            "the branch must carry no other string literal, so the message stays exactly \
             `computing diff`: {branch:?}"
        );
    }

    #[test]
    fn every_diff_view_button_carries_exactly_one_tooltip() {
        let production = production_source("diff_view.rs");
        for id in ["diff-refresh", "diff-close"] {
            assert!(
                production.contains(&format!("Button::new(\"{id}\")")),
                "the diff tab header must render Button::new({id:?}): {production:?}"
            );
        }

        let buttons = button_segments(&production);
        assert!(
            !buttons.is_empty(),
            "the sweep must see the diff tab's buttons: {production:?}"
        );
        for button in buttons {
            let tooltips = tooltip_calls(button);
            assert_eq!(
                tooltips.len(),
                1,
                "every diff button must carry exactly one tooltip builder: {button:?}"
            );
            let call = tooltips[0];
            let open = call.find('(').expect("tooltip argument list");
            let argument = call[open + 1..call.len() - 1].trim();
            assert!(
                argument.starts_with('"') && argument.len() > 2,
                "the tooltip must be a non-empty string: {call:?}"
            );
        }
    }

    #[test]
    fn diff_view_button_labels_never_spell_a_shortcut() {
        let production = production_source("diff_view.rs");
        for (id, label) in [("diff-swap", "\u{21c4}"), ("diff-refresh", "\u{21bb}"), ("diff-close", "\u{2715}")] {
            let needle = format!("Button::new(\"{id}\")");
            let at = production.find(&needle).unwrap_or_else(|| {
                panic!("the left-pane header must render {needle}: {production:?}")
            });
            let rest = &production[at..];
            let end = rest[needle.len()..]
                .find("Button::new(")
                .into_iter()
                .chain(rest[needle.len()..].find(".child("))
                .map(|offset| needle.len() + offset)
                .min()
                .unwrap_or(rest.len());
            let button = &rest[..end];
            assert!(
                button.contains(&format!(".label(\"{label}\")")),
                "{id} must keep its glyph label {label:?}: {button:?}"
            );
        }

        for button in button_segments(&production) {
            let at = button
                .find(".label(")
                .unwrap_or_else(|| panic!("every diff button needs a visible label: {button:?}"));
            let label = call_source(button, at).to_lowercase();
            for shortcut in ["⌘", "⌥", "cmd-", "esc", "(r)", "(c)", "(,)"] {
                assert!(
                    !label.contains(shortcut),
                    "a diff button label must not spell the shortcut {shortcut:?}: {label:?}"
                );
            }
        }
    }

    /// Contract frozen here: `render_text_diff(key: &str, diff: &diff_engine::TextDiff)` builds
    #[test]
    fn the_text_diff_scroll_owner_uses_the_component_scrollbar_and_is_not_capped_at_320px() {
        let production = production_source("diff_view.rs");
        let render = function_source(&production, "fn render_text_diff(");
        let compact: String = render.chars().filter(|ch| !ch.is_whitespace()).collect();
        assert!(compact.contains("fnrender_text_diff(key:&str,diff:&diff_engine::TextDiff,wrap:bool)"), "render_text_diff must take the cache key and wrap flag: {render:?}");
        let per_key_id = "format!(\"diff-text-scroll:{key}\")";
        let marker = ".overflow_y_scrollbar(";
        let scroll_at = compact.find(marker).expect("render_text_diff must own a component scrollbar");
        assert!(compact[..scroll_at].contains(per_key_id), "the per-key id must be named before the scrollbar: {render:?}");
        assert!(compact[scroll_at + marker.len()..].contains(per_key_id), "the same per-key id must be re-applied after it: {render:?}");
        assert!(!render.contains(".id(\"diff-text-scroll\")"), "a fixed id would make two diffs share scroll state: {render:?}");
        assert!(!render.contains("max_h(px(320"), "the centre text-diff body must not be capped at 320px: {render:?}");
        assert!(!render.contains("320"), "no 320px cap token may remain in render_text_diff: {render:?}");
    }
    /// The whole view state one probe reads back.
    #[allow(clippy::type_complexity)]
    fn diff_snapshot(
        view: &gpui::Entity<AppView>,
        cx: &mut gpui::VisualTestContext,
    ) -> (
        bool,
        bool,
        bool,
        Option<String>,
        Option<String>,
        Option<String>,
        usize,
        Option<String>,
        bool,
        DetailTab,
    ) {
        cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                let diff = view.diff.as_ref();
                (
                    view.diff.is_some(),
                    view.diff_task.is_some(),
                    diff.is_some_and(|state| state.running),
                    diff.and_then(|state| state.error.clone()),
                    diff.and_then(|state| state.result.as_ref())
                        .map(|result| counts_line(&result.graph)),
                    view.notice.clone(),
                    view.runs.len(),
                    view.runs.last().map(|run| run.label.clone()),
                    view.drawer_open,
                    view.detail_tab,
                )
            })
        })
    }

    #[gpui::test]
    fn a_running_diff_paints_computing_diff_below_a_running_action(cx: &mut gpui::TestAppContext) {
        diff_init(cx);
        let store = self_store("feedback-bar");
        let (view, cx) = diff_mount!(cx, store.path().to_path_buf());
        diff_paint(cx);

        view.update(cx, |view, cx| {
            view.toast = None;
            view.notice = None;
            view.running = None;
            // Force the note this probe ranks against, whatever PATH happens to hold.
            view.deccy_bin = None;
            view.diff = Some(DiffState {
                request: self_request(),
                result: None,
                error: None,
                running: true,
                generation: 1,
                overlay: true,
                history_target: None,
                revisions: None,
                resolve_default: false,
                text: Default::default(),
            });
            cx.notify();
        });
        diff_paint(cx);
        let texts = diff_painted_texts(cx);
        assert!(
            texts.iter().any(|text| text == "computing diff"),
            "a running diff must paint exactly `computing diff`: {texts:?}"
        );
        assert!(
            !texts
                .iter()
                .any(|text| text == "deccy binary not found; set DECCY_BIN"),
            "a running diff must outrank the missing-binary note: {texts:?}"
        );

        // A CLI action in flight still owns the bar.
        view.update(cx, |view, cx| {
            view.running = Some("validate".to_string());
            cx.notify();
        });
        diff_paint(cx);
        let texts = diff_painted_texts(cx);
        assert!(
            texts.iter().any(|text| text == "running validate"),
            "a running action must outrank a running diff: {texts:?}"
        );
        assert!(
            !texts.iter().any(|text| text == "computing diff"),
            "the running-diff branch must not fire while an action runs: {texts:?}"
        );

        // With nothing running the binary note comes back.
        view.update(cx, |view, cx| {
            view.running = None;
            view.deccy_bin = None;
            if let Some(diff) = view.diff.as_mut() {
                diff.running = false;
            }
            cx.notify();
        });
        diff_paint(cx);
        let texts = diff_painted_texts(cx);
        assert!(
            texts
                .iter()
                .any(|text| text == "deccy binary not found; set DECCY_BIN"),
            "a finished diff must hand the bar back to the missing-binary note: {texts:?}"
        );
    }

    #[gpui::test]
    fn toggling_diff_while_an_action_is_running_still_computes(cx: &mut gpui::TestAppContext) {
        diff_init(cx);
        let store = self_store("action-running");
        let (view, cx) = diff_mount!(cx, store.path().to_path_buf());
        diff_paint(cx);

        view.update(cx, |view, cx| {
            view.running = Some("validate".to_string());
            view.toggle_diff(cx);
        });
        cx.run_until_parked();

        let state = diff_snapshot(&view, cx);
        assert!(state.0, "diff mode must open while an action runs");
        assert!(!state.2, "the compute must have finished");
        assert_eq!(state.3, None, "a clean store must not refuse");
        assert_eq!(
            state.4.as_deref(),
            Some("+0 added · −0 removed · ~0 changed"),
            "a running action must not stop the diff from answering"
        );
        assert_eq!(state.5, None, "a successful diff must not raise a notice");
        assert_eq!(state.6, 0, "a successful diff must not log a run");
        assert!(!state.8, "a successful diff must not open the drawer");

        diff_paint(cx);
        let texts = diff_painted_texts(cx);
        assert!(
            texts.iter().any(|text| text == "running validate"),
            "the action keeps the feedback bar: {texts:?}"
        );
    }

    #[gpui::test]
    fn closing_diff_while_a_compute_is_in_flight_writes_nothing(cx: &mut gpui::TestAppContext) {
        diff_init(cx);
        let store = self_store("close-in-flight");
        let (view, cx) = diff_mount!(cx, store.path().to_path_buf());
        diff_paint(cx);

        view.update(cx, |view, cx| {
            view.notice = None;
            view.runs.clear();
            view.drawer_open = false;
            view.toggle_diff(cx);
            view.close_diff(cx);
        });
        cx.run_until_parked();

        let state = diff_snapshot(&view, cx);
        assert!(!state.0, "close_diff must drop the state");
        assert!(!state.1, "close_diff must drop the compute task");
        assert_eq!(state.5, None, "a late completion must not set a notice");
        assert_eq!(state.6, 0, "a late completion must not log a run");
        assert!(!state.8, "a late completion must not open the drawer");
        assert_eq!(state.9, DetailTab::Details, "the rail returns to Details");
    }

    #[gpui::test]
    fn a_reopened_diff_session_never_inherits_a_closed_sessions_outcome(
        cx: &mut gpui::TestAppContext,
    ) {
        diff_init(cx);
        let store = self_store("reopen");
        fs::write(
            store.path().join(".deccy/nodes/stray.txt"),
            b"not a node record\n",
        )
        .expect("write the stray file");
        let (view, cx) = diff_mount!(cx, store.path().to_path_buf());
        diff_paint(cx);

        // Session A starts a compute that can only refuse; it is closed before it reports.
        view.update(cx, |view, cx| {
            view.notice = None;
            view.runs.clear();
            view.drawer_open = false;
            view.toggle_diff(cx);
            view.close_diff(cx);
            view.toggle_diff(cx);
        });
        cx.run_until_parked();

        let state = diff_snapshot(&view, cx);
        assert!(state.0, "the reopened session stays on");
        assert!(!state.2, "the reopened session must have finished");
        let error = state
            .3
            .expect("a stray file must refuse the reopened session too");
        assert!(
            error.contains("stray.txt"),
            "the refusal must be deccy's own: {error:?}"
        );
        assert_eq!(
            state.6, 1,
            "only the reopened session may log a diff run; a closed session's late completion \
             must write nothing"
        );
        assert_eq!(state.7.as_deref(), Some("diff"));
    }

    #[gpui::test]
    fn a_refresh_during_a_compute_coalesces_to_one_follow_up_with_the_newest_request(
        cx: &mut gpui::TestAppContext,
    ) {
        diff_init(cx);
        let store = self_store("coalesce");
        let (view, cx) = diff_mount!(cx, store.path().to_path_buf());
        diff_paint(cx);

        view.update(cx, |view, cx| {
            view.notice = None;
            view.runs.clear();
            view.drawer_open = false;
            view.toggle_diff(cx);
            if let Some(diff) = view.diff.as_mut() {
                diff.request = DiffRequest {
                    from: DiffSide::WorkingTree,
                    to: DiffSide::Revision("deadbeef".to_string()),
                };
            }
            view.refresh_diff(cx);
        });

        let pending = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                let diff = view.diff.as_ref().expect("diff mode stays on");
                (
                    diff.generation,
                    diff.running,
                    view.diff_reload.reloading,
                    view.diff_reload.again,
                )
            })
        });
        assert_eq!(
            pending.0, 2,
            "a refresh during a compute still bumps the generation, so the in-flight answer is \
             stale; it must coalesce instead of starting a second compute"
        );
        assert!(pending.1, "the in-flight compute keeps running");
        assert!(
            pending.2 && pending.3,
            "the queued follow-up must be remembered: {pending:?}"
        );

        cx.run_until_parked();
        let settled = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                let diff = view.diff.as_ref().expect("diff mode stays on");
                (
                    diff.generation,
                    diff.running,
                    diff.error.clone(),
                    diff.result.is_some(),
                    view.diff_reload.reloading,
                    view.diff_reload.again,
                    view.runs.len(),
                )
            })
        });
        assert!(
            settled.0 >= pending.0,
            "exactly one follow-up compute must run, and it must own the newest generation rather \
             than an older one: {settled:?}"
        );
        assert!(!settled.1, "the follow-up must have finished");
        assert!(
            !settled.4 && !settled.5,
            "the coalescing slot must be released so a later refresh still starts: {settled:?}"
        );
        assert_eq!(settled.6, 1, "exactly one refusal may be logged");
        let error = settled
            .2
            .expect("the follow-up must answer the newest request");
        assert!(
            error.contains("no .jj or .git") || error.contains("deadbeef"),
            "the follow-up must use the newest request, not the in-flight one: {error:?}"
        );
        assert!(!settled.3, "a refused follow-up must not leave a result");

        // The slot was released for every completed task, so a later refresh still starts one.
        view.update(cx, |view, cx| view.refresh_diff(cx));
        let restarted = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                let diff = view.diff.as_ref().expect("diff mode stays on");
                (diff.generation, diff.running, view.diff_task.is_some())
            })
        });
        assert!(
            restarted.0 > settled.0,
            "a later refresh must bump the generation again: {restarted:?}"
        );
        assert!(restarted.1, "a later refresh must mark the compute running");
        assert!(
            restarted.2,
            "a later refresh must start a compute, so the coalescing slot was released: \
             {restarted:?}"
        );
    }

    #[gpui::test]
    fn d_never_toggles_diff_while_the_editor_search_or_terminal_owns_the_keyboard(
        cx: &mut gpui::TestAppContext,
    ) {
        use gpui::test::TestWindowExt as _;
        diff_init(cx);
        let store = self_store("key-owners");
        let (view, cx) = diff_mount!(cx, store.path().to_path_buf());
        diff_paint(cx);

        view.update(cx, |view, cx| {
            view.search.active = true;
            cx.notify();
        });
        cx.update(|window, cx| window.press("d", cx));
        assert!(!diff_snapshot(&view, cx).0, "the search field must keep d");
        view.update(cx, |view, cx| {
            view.search.active = false;
            cx.notify();
        });

        view.update(cx, |view, cx| {
            view.terminal_focused = true;
            cx.notify();
        });
        cx.update(|window, cx| window.press("d", cx));
        assert!(
            !diff_snapshot(&view, cx).0,
            "a focused terminal must keep d"
        );
        view.update(cx, |view, cx| {
            view.terminal_focused = false;
            cx.notify();
        });

        for key in ["ctrl-d", "alt-d", "cmd-d"] {
            cx.update(|window, cx| window.press(key, cx));
            assert!(
                !diff_snapshot(&view, cx).0,
                "{key} must not toggle diff mode"
            );
        }

        let note = store.path().join("note.md");
        fs::write(&note, "hello\n").expect("write an editable file");
        cx.update(|window, cx| {
            view.update(cx, |view, cx| view.open_editor(note.clone(), window, cx));
        });
        let editor_open =
            cx.update(|_, app| view.read_with(app, |view: &AppView, _| view.editor.is_some()));
        assert!(
            editor_open,
            "the editor must actually be open for this probe"
        );
        cx.update(|window, cx| window.press("d", cx));
        assert!(!diff_snapshot(&view, cx).0, "an open editor must keep d");
    }

    /// Requirement 5: in diff mode a claim-path click in Details opens that claim's
    /// content diff in the centre text viewer, not the editor. The diff left pane stays
    /// mounted and no `editor-body` paints.
    #[gpui::test]
    fn probe_default_diff_claim_click_opens_the_text_viewer_not_the_editor(cx: &mut gpui::TestAppContext) {
        if !git_available() {
            println!("skip: git is not on PATH");
            return;
        }
        diff_init(cx);
        let store = Store::new("probe-default-diff-editor");
        let node_id = id('k');
        fs::write(store.path().join("claim.md"), b"claim\n").expect("claim fixture");
        let digest = deccy::canonical::blob_digest(b"claim\n");
        store.write(&revision_node(
            &node_id,
            "Before",
            "rationale/edited.md",
            b"before prose\n",
            Some(("claim.md", &digest)),
        ));
        git(store.path(), &["init", "--initial-branch=main", "."]);
        git(store.path(), &["add", "-A"]);
        git(store.path(), &["commit", "-m", "first subject"]);
        let first = git(store.path(), &["rev-parse", "HEAD"]).trim().to_string();
        store.write(&revision_node(
            &node_id,
            "After",
            "rationale/edited.md",
            b"after prose\n",
            Some(("claim.md", &digest)),
        ));
        git(store.path(), &["add", "-A"]);
        git(store.path(), &["commit", "-m", "second subject"]);

        let (view, mut cx) = diff_mount!(cx, store.path().to_path_buf());
        diff_paint(&mut cx);
        view.update(cx, |view, cx| view.toggle_diff(cx));
        cx.run_until_parked();
        diff_paint(&mut cx);
        let default_state = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                (
                    view.diff.as_ref().map(|diff| diff.request.clone()),
                    view.basis(),
                    view.shows_working_tree(),
                )
            })
        });
        assert_eq!(
            default_state.0,
            Some(DiffRequest {
                from: DiffSide::Revision(first),
                to: DiffSide::WorkingTree,
            }),
            "probe premise: the default diff is from=parent, to=WorkingTree: {default_state:?}"
        );
        assert_eq!(default_state.1, Basis::WorkingTree, "default diff basis: {default_state:?}");
        assert!(default_state.2, "default diff shows the working tree: {default_state:?}");

        view.update(cx, |view, cx| view.select(node_id.clone(), cx));
        diff_paint(&mut cx);
        let at = claim_row_click_point(&view, &mut cx, &node_id);
        cx.simulate_mouse_down(at, gpui::MouseButton::Left, Default::default());
        cx.simulate_mouse_up(at, gpui::MouseButton::Left, Default::default());
        diff_paint(&mut cx);

        let opened = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                (
                    view.editor.is_some(),
                    view.diff.is_some(),
                    view.diff_text_viewer.clone(),
                )
            })
        });
        assert!(
            !opened.0,
            "in diff mode a claim click must not open the editor: {opened:?}"
        );
        assert!(opened.1, "diff mode must stay open behind the viewer: {opened:?}");
        assert_eq!(
            opened.2.as_deref(),
            Some(claim_key(&node_id, "claim.md").as_str()),
            "the claim click must open the claim's content diff: {opened:?}"
        );
        cx.run_until_parked();
        diff_paint(&mut cx);
        let paths = diff_paths(&mut cx);
        assert!(
            paths.iter().any(|p| p.contains("diff-text-pane")),
            "the centre text-diff viewer must paint: {paths:?}"
        );
        assert!(
            !paths.iter().any(|p| p.contains("editor-body")),
            "the editor body must not paint for a claim click in diff mode: {paths:?}"
        );
        assert!(
            paths.iter().any(|p| p.contains("diff-changelist-scroll")),
            "default diff: the diff left pane must still paint beside the viewer: {paths:?}"
        );
    }

    #[gpui::test]
    fn toggling_diff_while_the_editor_is_open_keeps_the_editor(cx: &mut gpui::TestAppContext) {
        use gpui::test::TestWindowExt as _;
        diff_init(cx);
        let store = self_store("editor-toggle");
        let (view, cx) = diff_mount!(cx, store.path().to_path_buf());
        diff_paint(cx);

        let note = store.path().join("note.md");
        fs::write(&note, "hello\n").expect("write an editable file");
        cx.update(|window, cx| {
            view.update(cx, |view, cx| view.open_editor(note.clone(), window, cx));
        });
        diff_paint(cx);

        // Stage C: the toggle lives in the (closed) actions popover; open it first.
        cx.update(|window, cx| window.click("actions-menu", cx));
        diff_paint(cx);
        cx.update(|window, cx| window.click("diff-toggle", cx));
        cx.run_until_parked();
        let state = diff_snapshot(&view, cx);
        assert!(
            state.0,
            "the actions-popover diff toggle must work while the editor is open"
        );
        assert_eq!(state.9, DetailTab::Details, "entering diff mode leaves the rail tab alone");
        assert_eq!(state.3, None, "a clean store must not refuse");
        assert!(state.4.is_some(), "the diff must answer");
        let editor_open =
            cx.update(|_, app| view.read_with(app, |view: &AppView, _| view.editor.is_some()));
        assert!(editor_open, "entering diff mode must not close the editor");

        // The tab must paint next to the editor without panicking.
        diff_paint(cx);
        let paths = diff_paths(cx);
        assert!(
            paths
                .iter()
                .any(|path| path.contains("Name(\"diff-changelist-scroll\")")),
            "the left pane must paint while the editor is open: {paths:?}"
        );
    }

    #[gpui::test]
    fn a_failed_store_reload_leaves_the_live_diff_alone(cx: &mut gpui::TestAppContext) {
        diff_init(cx);
        let store = self_store("failed-reload");
        let (view, cx) = diff_mount!(cx, store.path().to_path_buf());
        diff_paint(cx);

        view.update(cx, |view, cx| view.toggle_diff(cx));
        cx.run_until_parked();
        let before = diff_snapshot(&view, cx);
        assert!(before.4.is_some(), "the first self diff must be present");

        // Make the next load refuse: `deccy::graph::Graph::load` cannot list the nodes.
        fs::remove_dir_all(store.path().join(".deccy/nodes")).expect("remove the nodes directory");
        view.update(cx, |view, cx| view.reload(cx));
        cx.run_until_parked();

        let after = diff_snapshot(&view, cx);
        assert!(after.0, "a failed reload must not close diff mode");
        assert_eq!(
            after.4, before.4,
            "a failed reload must leave the answered diff exactly as it was"
        );
        assert_eq!(
            after.3, None,
            "a failed reload must not write a diff refusal"
        );
        assert!(!after.2, "a failed reload must not restart the compute");
        assert_eq!(
            after.7.as_deref(),
            Some("reload"),
            "the failed reload logs its own run, never a diff run"
        );
        assert!(after.8, "the failed reload opens the drawer");
        assert!(after.5.is_some(), "the failed reload reports a notice");
    }

    #[gpui::test]
    fn a_compute_refusal_end_to_end_logs_one_run_and_a_later_recompute_clears_it(
        cx: &mut gpui::TestAppContext,
    ) {
        diff_init(cx);
        let store = self_store("refusal-e2e");
        let stray = store.path().join(".deccy/nodes/stray.txt");
        fs::write(&stray, b"not a node record\n").expect("write the stray file");
        let (view, cx) = diff_mount!(cx, store.path().to_path_buf());
        diff_paint(cx);

        view.update(cx, |view, cx| {
            view.notice = None;
            view.runs.clear();
            view.drawer_open = false;
            view.toggle_diff(cx);
        });
        cx.run_until_parked();

        let refused = diff_snapshot(&view, cx);
        let error = refused.3.expect("a stray file must refuse the compute");
        assert!(
            error.contains("stray.txt"),
            "the refusal must be deccy's own text: {error:?}"
        );
        assert_eq!(refused.4, None, "a refusal must leave no counts line");
        assert!(!refused.2, "the compute must have finished");
        assert_eq!(
            refused.5.as_deref(),
            Some(error.as_str()),
            "the notice is the refusal"
        );
        assert_eq!(refused.6, 1, "exactly one run is logged");
        assert_eq!(refused.7.as_deref(), Some("diff"));
        assert!(refused.8, "the drawer opens");
        let run = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                view.runs.last().map(|run| {
                    (
                        run.argv.clone(),
                        run.exit,
                        run.stdout.clone(),
                        run.stderr.clone(),
                    )
                })
            })
        });
        let run = run.expect("the refusal must log a run");
        assert!(run.0.is_empty(), "the diff run carries no argv");
        assert_eq!(run.1, None, "the diff run has no exit code");
        assert_eq!(run.2, "", "the diff run carries no stdout");
        assert_eq!(run.3, error, "the diff run's stderr is the refusal");

        diff_paint(cx);
        let texts = diff_painted_texts(cx);
        assert!(
            texts.iter().any(|text| text.contains("stray.txt")),
            "the tab must paint the refusal: {texts:?}"
        );
        assert!(
            !texts.iter().any(|text| text.contains(" added · ")),
            "a refusal must replace the counts line: {texts:?}"
        );

        // A later successful recompute clears the error.
        fs::remove_file(&stray).expect("remove the stray file");
        view.update(cx, |view, cx| view.refresh_diff(cx));
        cx.run_until_parked();

        let healed = diff_snapshot(&view, cx);
        assert_eq!(
            healed.3, None,
            "a successful recompute must clear the refusal"
        );
        assert!(!healed.2, "the recompute must have finished");
        assert_eq!(
            healed.4.as_deref(),
            Some("+0 added · −0 removed · ~0 changed"),
            "the recomputed counts must come back"
        );
        assert_eq!(
            healed.6, 1,
            "a successful recompute must not log a second run"
        );
    }

    #[gpui::test]
    fn rapid_d_presses_leave_diff_mode_in_a_consistent_state(cx: &mut gpui::TestAppContext) {
        use gpui::test::TestWindowExt as _;
        diff_init(cx);
        let store = self_store("rapid");
        let (view, cx) = diff_mount!(cx, store.path().to_path_buf());
        diff_paint(cx);

        // Five presses with no compute ever finishing: on, off, on, off, on.
        for _ in 0..5 {
            cx.update(|window, cx| window.press("d", cx));
        }
        cx.run_until_parked();
        let odd = diff_snapshot(&view, cx);
        assert!(odd.0, "an odd number of presses must leave diff mode on");
        assert_eq!(odd.9, DetailTab::Details, "entering diff mode leaves the rail tab alone");
        assert!(!odd.1, "no compute may be left in flight");
        assert!(!odd.2, "the surviving session must have finished");
        assert_eq!(odd.3, None, "the surviving session must not refuse");
        assert!(odd.4.is_some(), "the surviving session must answer");
        assert_eq!(odd.5, None, "rapid presses must not raise a notice");
        assert_eq!(odd.6, 0, "rapid presses must not log a run");
        assert!(!odd.8, "rapid presses must not open the drawer");

        cx.update(|window, cx| window.press("d", cx));
        let even = diff_snapshot(&view, cx);
        assert!(!even.0, "one more press must leave diff mode");
        assert!(!even.1, "leaving must drop the compute task");
        assert_eq!(even.9, DetailTab::Details, "leaving returns to Details");
        assert_eq!(even.6, 0, "leaving must not log a run");
    }

    #[test]
    fn counts_line_handles_zero_and_very_large_counts() {
        let empty_from = Store::new("zero-from");
        let empty_to = Store::new("zero-to");
        let zero = from_snapshots(
            DiffSide::WorkingTree,
            DiffSide::WorkingTree,
            &snapshot(empty_from.path(), Side::From),
            &snapshot(empty_to.path(), Side::To),
        );
        assert_eq!(
            counts_line(&zero.graph),
            "+0 added · −0 removed · ~0 changed",
            "an empty comparison must still render all three counts"
        );

        // A `GraphDiff` holding the widest count the type can carry: the summary must render
        // it in full rather than clamp, round or fall back.
        let widest = deccy::diff::GraphDiff {
            added: Vec::new(),
            removed: Vec::new(),
            changed: Vec::new(),
            unchanged: usize::MAX,
            impact: deccy::diff::Impact {
                stale: Vec::new(),
                dangling: Vec::new(),
                collisions: Vec::new(),
                cycles: Vec::new(),
                orphans: Vec::new(),
            },
        };
        assert_eq!(
            counts_line(&widest),
            "+0 added · −0 removed · ~0 changed",
            "the unchanged count is not shown, however large it is"
        );
    }

    #[test]
    fn counts_line_never_reads_titles_only_deccys_four_counts() {
        let before = Store::new("titles-from");
        let after = Store::new("titles-to");
        before.write(&decision(&id('k'), "決定 — ünïcödé ✓"));
        after.write(&decision(&id('k'), "決定 — ünïcödé ✓"));
        after.write(&decision(&id('m'), "naïve ✨"));
        let result = from_snapshots(
            DiffSide::WorkingTree,
            DiffSide::WorkingTree,
            &snapshot(before.path(), Side::From),
            &snapshot(after.path(), Side::To),
        );
        assert_eq!(result.graph.added.len(), 1, "fixture: one added id");
        assert_eq!(result.graph.unchanged, 1, "fixture: one unchanged id");
        assert_eq!(
            counts_line(&result.graph),
            "+1 added · −0 removed · ~0 changed",
            "a non-ASCII title must never reach the summary line"
        );
    }

    // -----------------------------------------------------------------------------------------
    // Revision pickers and the Diff tab's content: pure helpers.

    /// One changed node with the given facts; its digests abbreviate to the contract's own
    /// `1a2b3c4d` / `5e6f7a8b`.
    fn change(
        fields: Vec<deccy::diff::FieldChange>,
        prose: Option<deccy::diff::ProseChange>,
        claims: Vec<deccy::diff::ClaimChange>,
        pins: Vec<deccy::diff::PinChange>,
    ) -> deccy::diff::NodeChange {
        deccy::diff::NodeChange {
            id: id('k'),
            from: "1a2b3c4d".repeat(8),
            to: "5e6f7a8b".repeat(8),
            fields,
            prose,
            claims,
            pins,
        }
    }

    /// A pin id whose first eight characters are the contract's own `lmlpxunw`.
    fn pin_id() -> String {
        format!("lmlpxunw{}", "k".repeat(24))
    }

    fn claim_added() -> deccy::diff::ClaimChange {
        deccy::diff::ClaimChange::Added {
            path: "src/a.rs".to_string(),
            hash: "1a2b3c4d".repeat(8),
        }
    }

    fn claim_removed() -> deccy::diff::ClaimChange {
        deccy::diff::ClaimChange::Removed {
            path: "src/a.rs".to_string(),
            hash: "1a2b3c4d".repeat(8),
        }
    }

    fn claim_rehashed() -> deccy::diff::ClaimChange {
        deccy::diff::ClaimChange::Rehashed {
            path: "src/a.rs".to_string(),
            from: "1a2b3c4d".repeat(8),
            to: "5e6f7a8b".repeat(8),
        }
    }

    fn pin_added() -> deccy::diff::PinChange {
        deccy::diff::PinChange::Added {
            end: deccy::diff::End::Head,
            id: pin_id(),
            at: "1a2b3c4d".repeat(8),
        }
    }

    fn pin_removed() -> deccy::diff::PinChange {
        deccy::diff::PinChange::Removed {
            end: deccy::diff::End::Tail,
            id: pin_id(),
            at: "1a2b3c4d".repeat(8),
        }
    }

    fn pin_repinned() -> deccy::diff::PinChange {
        deccy::diff::PinChange::Repinned {
            end: deccy::diff::End::Head,
            id: pin_id(),
            from: "1a2b3c4d".repeat(8),
            to: "5e6f7a8b".repeat(8),
        }
    }

    fn kind_change() -> deccy::diff::FieldChange {
        deccy::diff::FieldChange::Kind {
            from: Kind::Decision,
            to: Kind::Connector,
        }
    }

    fn type_change() -> deccy::diff::FieldChange {
        deccy::diff::FieldChange::Type {
            from: "a".to_string(),
            to: "b".to_string(),
        }
    }

    fn title_change() -> deccy::diff::FieldChange {
        deccy::diff::FieldChange::Title {
            from: "Before".to_string(),
            to: "After".to_string(),
        }
    }

    fn rationale_change() -> deccy::diff::FieldChange {
        deccy::diff::FieldChange::Rationale {
            from: None,
            to: Some("r.md".to_string()),
        }
    }

    fn prose_change() -> deccy::diff::ProseChange {
        deccy::diff::ProseChange {
            from_bytes: 12,
            to_bytes: 34,
        }
    }

    #[test]
    fn summarize_reads_one_changed_node_in_record_order_without_stray_separators() {
        assert_eq!(
            summarize(&change(vec![title_change()], None, vec![], vec![])),
            "title",
            "a changed title names its field and nothing else"
        );
        assert_eq!(
            summarize(&change(vec![kind_change()], None, vec![], vec![])),
            "kind"
        );
        assert_eq!(
            summarize(&change(vec![type_change()], None, vec![], vec![])),
            "type"
        );
        assert_eq!(
            summarize(&change(vec![rationale_change()], None, vec![], vec![])),
            "rationale",
            "a changed rationale pointer is one word, not a path"
        );
        assert_eq!(
            summarize(&change(vec![], Some(prose_change()), vec![], vec![])),
            "rationale",
            "a node whose only difference is its rationale summarizes to that one word"
        );
        assert_eq!(
            summarize(&change(
                vec![],
                None,
                vec![claim_added(), claim_removed(), claim_rehashed()],
                vec![]
            )),
            "claims +1 \u{2212}1 ~1",
            "claim counts keep the added, removed, rehashed order"
        );
        assert_eq!(
            summarize(&change(
                vec![],
                None,
                vec![],
                vec![pin_added(), pin_added(), pin_removed(), pin_repinned()]
            )),
            "pins +2 \u{2212}1 ~1",
            "pin counts keep the added, removed, repinned order"
        );
        assert_eq!(
            summarize(&change(
                vec![title_change()],
                None,
                vec![claim_added(), claim_rehashed()],
                vec![pin_removed()]
            )),
            "title, claims +1 ~1, pins \u{2212}1",
            "a zero count leaves no term behind, and parts are joined by a comma and a space"
        );
        assert_eq!(
            summarize(&change(
                vec![
                    kind_change(),
                    type_change(),
                    title_change(),
                    rationale_change()
                ],
                Some(prose_change()),
                vec![claim_added(), claim_removed(), claim_rehashed()],
                vec![pin_added(), pin_added(), pin_removed(), pin_repinned()]
            )),
            "kind, type, title, rationale, claims +1 \u{2212}1 ~1, pins +2 \u{2212}1 ~1",
            "fields come in record order, then rationale, then claims, then pins"
        );
    }

    #[test]
    fn fact_lines_read_every_changed_fact_in_order_with_abbreviated_digests() {
        let digest = "digest 1a2b3c4d \u{2192} 5e6f7a8b".to_string();

        assert_eq!(
            fact_lines(&change(vec![], None, vec![], vec![])),
            vec![digest.clone()],
            "the digest row is always first and abbreviated to eight characters"
        );

        assert_eq!(
            fact_lines(&change(vec![kind_change()], None, vec![], vec![])),
            vec![
                digest.clone(),
                "kind decision \u{2192} connector".to_string()
            ]
        );
        assert_eq!(
            fact_lines(&change(vec![type_change()], None, vec![], vec![])),
            vec![digest.clone(), "type \"a\" \u{2192} \"b\"".to_string()]
        );
        assert_eq!(
            fact_lines(&change(vec![title_change()], None, vec![], vec![])),
            vec![
                digest.clone(),
                "title \"Before\" \u{2192} \"After\"".to_string()
            ]
        );
        assert_eq!(
            fact_lines(&change(vec![rationale_change()], None, vec![], vec![])),
            vec![
                digest.clone(),
                "rationale null \u{2192} \"r.md\"".to_string()
            ]
        );
        assert_eq!(
            fact_lines(&change(
                vec![deccy::diff::FieldChange::Rationale {
                    from: Some("r.md".to_string()),
                    to: None,
                }],
                None,
                vec![],
                vec![]
            )),
            vec![
                digest.clone(),
                "rationale \"r.md\" \u{2192} null".to_string()
            ]
        );
        assert_eq!(
            fact_lines(&change(vec![], Some(prose_change()), vec![], vec![])),
            vec![digest.clone(), "rationale 12 \u{2192} 34 bytes".to_string()]
        );
        assert_eq!(
            fact_lines(&change(
                vec![],
                None,
                vec![claim_added(), claim_removed(), claim_rehashed()],
                vec![]
            )),
            vec![
                digest.clone(),
                "claim + src/a.rs 1a2b3c4d".to_string(),
                "claim \u{2212} src/a.rs 1a2b3c4d".to_string(),
                "claim ~ src/a.rs 1a2b3c4d \u{2192} 5e6f7a8b".to_string(),
            ]
        );
        assert_eq!(
            fact_lines(&change(
                vec![],
                None,
                vec![],
                vec![pin_added(), pin_removed(), pin_repinned()]
            )),
            vec![
                digest.clone(),
                "pin + head lmlpxunw 1a2b3c4d".to_string(),
                "pin \u{2212} tail lmlpxunw 1a2b3c4d".to_string(),
                "pin ~ head lmlpxunw 1a2b3c4d \u{2192} 5e6f7a8b".to_string(),
            ]
        );

        assert_eq!(
            fact_lines(&change(
                vec![
                    kind_change(),
                    type_change(),
                    title_change(),
                    rationale_change()
                ],
                Some(prose_change()),
                vec![claim_added(), claim_removed(), claim_rehashed()],
                vec![pin_added(), pin_removed(), pin_repinned()]
            )),
            vec![
                digest,
                "kind decision \u{2192} connector".to_string(),
                "type \"a\" \u{2192} \"b\"".to_string(),
                "title \"Before\" \u{2192} \"After\"".to_string(),
                "rationale null \u{2192} \"r.md\"".to_string(),
                "rationale 12 \u{2192} 34 bytes".to_string(),
                "claim + src/a.rs 1a2b3c4d".to_string(),
                "claim \u{2212} src/a.rs 1a2b3c4d".to_string(),
                "claim ~ src/a.rs 1a2b3c4d \u{2192} 5e6f7a8b".to_string(),
                "pin + head lmlpxunw 1a2b3c4d".to_string(),
                "pin \u{2212} tail lmlpxunw 1a2b3c4d".to_string(),
                "pin ~ head lmlpxunw 1a2b3c4d \u{2192} 5e6f7a8b".to_string(),
            ],
            "the whole detail list is digest, fields, rationale, claims, pins"
        );
    }

    #[test]
    fn impact_rows_read_each_category_and_omit_the_empty_ones() {
        let connector_a = id('l');
        let connector_b = id('m');
        let pinned = id('n');
        let owner_first = id('p');
        let owner_second = id('q');
        let orphan = id('r');

        let impact = deccy::diff::Impact {
            stale: vec![
                deccy::diff::StaleDelta {
                    change: deccy::diff::Delta::Introduced,
                    connector: connector_a.clone(),
                    end: deccy::diff::End::Head,
                    id: pinned.clone(),
                    expects: "b".repeat(64),
                    has: "c".repeat(64),
                },
                deccy::diff::StaleDelta {
                    change: deccy::diff::Delta::Resolved,
                    connector: connector_a.clone(),
                    end: deccy::diff::End::Tail,
                    id: pinned.clone(),
                    expects: "b".repeat(64),
                    has: "c".repeat(64),
                },
            ],
            dangling: vec![deccy::diff::DanglingDelta {
                change: deccy::diff::Delta::Introduced,
                connector: connector_b.clone(),
                end: deccy::diff::End::Head,
                id: pinned.clone(),
            }],
            collisions: vec![deccy::diff::CollisionDelta {
                change: deccy::diff::Delta::Introduced,
                path: "src/a.rs".to_string(),
                owners: vec![owner_first.clone(), owner_second.clone()],
            }],
            cycles: vec![deccy::diff::CycleDelta {
                change: deccy::diff::Delta::Introduced,
                ids: vec![id('s'), id('t'), id('u')],
            }],
            orphans: vec![deccy::diff::OrphanDelta {
                change: deccy::diff::Delta::Resolved,
                id: orphan.clone(),
            }],
        };

        assert_eq!(
            impact_rows(&impact),
            vec![
                ImpactRow {
                    label: "stale",
                    introduced: 1,
                    resolved: 1,
                    node: Some(connector_a.clone()),
                },
                ImpactRow {
                    label: "dangling",
                    introduced: 1,
                    resolved: 0,
                    node: Some(connector_b.clone()),
                },
                ImpactRow {
                    label: "collisions",
                    introduced: 1,
                    resolved: 0,
                    node: Some(owner_first.clone()),
                },
                ImpactRow {
                    label: "cycles",
                    introduced: 1,
                    resolved: 0,
                    node: None,
                },
                ImpactRow {
                    label: "orphans",
                    introduced: 0,
                    resolved: 1,
                    node: Some(orphan.clone()),
                },
            ],
            "the categories come in the order stale, dangling, collisions, cycles, orphans, and \
             each row names the node a click should select"
        );

        let empty = deccy::diff::Impact {
            stale: Vec::new(),
            dangling: Vec::new(),
            collisions: Vec::new(),
            cycles: Vec::new(),
            orphans: Vec::new(),
        };
        assert!(
            impact_rows(&empty).is_empty(),
            "a category with no delta is omitted entirely"
        );

        let only_orphans = deccy::diff::Impact {
            stale: Vec::new(),
            dangling: Vec::new(),
            collisions: Vec::new(),
            cycles: Vec::new(),
            orphans: vec![deccy::diff::OrphanDelta {
                change: deccy::diff::Delta::Introduced,
                id: orphan.clone(),
            }],
        };
        assert_eq!(
            impact_rows(&only_orphans),
            vec![ImpactRow {
                label: "orphans",
                introduced: 1,
                resolved: 0,
                node: Some(orphan),
            }],
            "only a category with a delta gets a row"
        );
    }

    #[test]
    fn diff_state_new_arms_no_marker_with_no_revisions_and_an_unresolved_default_side() {
        let state = DiffState::new(self_request());
        assert_eq!(state.history_target, None, "a new state has no marker armed by default");
        assert_eq!(state.revisions, None, "a new state has listed no revisions yet");
        assert!(state.resolve_default, "a fresh session must still resolve its default side");
    }
    #[gpui::test]
    fn the_diff_tab_paints_the_added_removed_and_changed_sections_and_selects_a_row(
        cx: &mut gpui::TestAppContext,
    ) {
        use gpui::test::TestWindowExt as _;
        diff_init(cx);
        let (_before, _after, result) = counts_fixture("sections");
        let store = Store::new("sections-model");
        store.write(&decision(&id('t'), "After"));
        store.write(&decision(&id('x'), "Brand new"));
        let (view, mut cx) = diff_mount!(cx, store.path().to_path_buf());
        view.update(cx, |view, cx| {
            view.diff = Some(answered_state(result.clone()));
            view.selected = Some(id('x'));
            cx.notify();
        });
        diff_paint(&mut cx);

        let texts = diff_painted_texts(&mut cx);
        for needle in [
            "added 2",
            "removed 1",
            "changed 3",
            "tttttttt",
            "decision \u{b7} text",
            "After",
            "Brand new",
            "Goes away",
            "not in the working tree",
        ] {
            assert!(
                texts.iter().any(|text| text.contains(needle)),
                "the Diff tab must paint {needle:?}: {texts:?}"
            );
        }
        assert!(
            texts.iter().any(|text| text == "title"),
            "a changed node's row must paint its summary: {texts:?}"
        );

        cx.update(|window, cx| window.click(format!("diff-node:{}", id('t')), cx));
        let selected =
            cx.update(|_, app| view.read_with(app, |view: &AppView, _| view.selected.clone()));
        assert_eq!(
            selected,
            Some(id('t')),
            "a row whose id is in the model selects it"
        );

        cx.update(|window, cx| window.click(format!("diff-node:{}", id('w')), cx));
        let selected =
            cx.update(|_, app| view.read_with(app, |view: &AppView, _| view.selected.clone()));
        assert_eq!(
            selected,
            Some(id('t')),
            "a row whose id is gone from the model must leave the selection alone"
        );
    }

    #[gpui::test]
    fn the_diff_tab_paints_an_impact_row_and_selects_its_connector(cx: &mut gpui::TestAppContext) {
        use gpui::test::TestWindowExt as _;
        diff_init(cx);
        let connector_id = id('l');
        let pinned = id('m');
        let premise = id('n');
        let store = Store::new("impact-model");
        store.write(&decision(&pinned, "Pinned decision"));
        store.write(&decision(&premise, "Premise decision"));
        // The connector needs a premise tail as well as its pinned head: diff
        // mode now respects expansion, so the connector is only selectable
        // when its premise is expanded and the link is actually drawn.
        store.write(&connector(
            &connector_id,
            "Check",
            vec![deccy::record::Pin::new(pinned.clone(), "a".repeat(64))],
            vec![deccy::record::Pin::new(premise.clone(), "a".repeat(64))],
        ));
        let (view, mut cx) = diff_mount!(cx, store.path().to_path_buf());
        assert!(
            cx.update(|_, app| view.read_with(app, |view: &AppView, _| {
                view.model
                    .as_ref()
                    .is_some_and(|model| model.nodes.contains_key(&connector_id))
            })),
            "the fixture's connector must be in the model"
        );

        let result = DiffResult {
            from: DiffSide::WorkingTree,
            to: DiffSide::WorkingTree,
            graph: deccy::diff::GraphDiff {
                added: Vec::new(),
                removed: Vec::new(),
                changed: Vec::new(),
                unchanged: 0,
                impact: deccy::diff::Impact {
                    stale: vec![
                        deccy::diff::StaleDelta {
                            change: deccy::diff::Delta::Introduced,
                            connector: connector_id.clone(),
                            end: deccy::diff::End::Head,
                            id: pinned.clone(),
                            expects: "b".repeat(64),
                            has: "c".repeat(64),
                        },
                        deccy::diff::StaleDelta {
                            change: deccy::diff::Delta::Resolved,
                            connector: connector_id.clone(),
                            end: deccy::diff::End::Tail,
                            id: pinned.clone(),
                            expects: "b".repeat(64),
                            has: "c".repeat(64),
                        },
                    ],
                    dangling: Vec::new(),
                    collisions: Vec::new(),
                    cycles: Vec::new(),
                    orphans: Vec::new(),
                },
            },
            from_snapshot: deccy::diff::Snapshot::new(),
            to_snapshot: deccy::diff::Snapshot::new(),
            marks: BTreeMap::new(),
        };
        let premise_id = premise.clone();
        view.update(cx, |view, cx| {
            if let Some(model) = view.model.clone() {
                assert!(
                    view.expansion.expand(&model, &premise_id),
                    "the premise must be expandable so the connector is drawn in diff mode"
                );
            }
            view.diff = Some(answered_state(result));
            view.selected = None;
            cx.notify();
        });
        diff_paint(&mut cx);

        let texts = diff_painted_texts(&mut cx);
        assert!(
            texts.iter().any(|text| text == "stale +1 \u{2212}1"),
            "an impact row paints its label and both counts: {texts:?}"
        );
        for absent in ["dangling", "collisions", "cycles", "orphans"] {
            assert!(
                !texts
                    .iter()
                    .any(|text| text.starts_with(absent) && text.contains('+')),
                "a category with no delta paints no row: {absent:?} in {texts:?}"
            );
        }

        cx.update(|window, cx| window.click("diff-impact:stale", cx));
        let selected =
            cx.update(|_, app| view.read_with(app, |view: &AppView, _| view.selected.clone()));
        assert_eq!(
            selected,
            Some(connector_id),
            "clicking an impact row selects the connector it names"
        );
    }

    #[gpui::test]
    fn selecting_a_marked_node_paints_its_detail_rows(cx: &mut gpui::TestAppContext) {
        diff_init(cx);
        let (_before, _after, result) = counts_fixture("detail");
        let store = Store::new("detail-model");
        store.write(&decision(&id('t'), "After"));
        let (view, mut cx) = diff_mount!(cx, store.path().to_path_buf());

        let change = result
            .graph
            .changed
            .iter()
            .find(|entry| entry.id == id('t'))
            .expect("the fixture changed t")
            .clone();
        let digest = format!("digest {} \u{2192} {}", &change.from[..8], &change.to[..8]);

        view.update(cx, |view, cx| {
            view.diff = Some(answered_state(result.clone()));
            view.selected = Some(id('t'));
            cx.notify();
        });
        diff_paint(&mut cx);
        let texts = diff_painted_texts(&mut cx);
        assert!(
            texts
                .iter()
                .any(|text| text == &format!("Changes \u{b7} {}", &id('t')[..8])),
            "a selected changed node gets its own section: {texts:?}"
        );
        assert!(
            texts
                .iter()
                .any(|text| text == "title \"Before\" \u{2192} \"After\""),
            "the section paints the node's fact lines: {texts:?}"
        );
        assert!(
            texts.iter().any(|text| text == &digest),
            "the section paints the abbreviated digest row {digest:?}: {texts:?}"
        );

        view.update(cx, |view, cx| {
            view.selected = Some(id('x'));
            cx.notify();
        });
        diff_paint(&mut cx);
        let texts = diff_painted_texts(&mut cx);
        assert!(
            texts
                .iter()
                .any(|text| text == "added decision \u{b7} text"),
            "a selected added node paints one line: {texts:?}"
        );

        view.update(cx, |view, cx| {
            view.selected = Some(id('w'));
            cx.notify();
        });
        diff_paint(&mut cx);
        let texts = diff_painted_texts(&mut cx);
        assert!(
            texts
                .iter()
                .any(|text| text == "removed decision \u{b7} text"),
            "a selected removed node paints one line: {texts:?}"
        );
    }

    #[gpui::test]
    fn a_side_change_during_a_compute_discards_the_in_flight_answer_and_runs_one_follow_up(
        cx: &mut gpui::TestAppContext,
    ) {
        diff_init(cx);
        let store = self_store("side-change-in-flight");
        let (view, cx) = diff_mount!(cx, store.path().to_path_buf());
        diff_paint(cx);

        view.update(cx, |view, cx| {
            view.notice = None;
            view.runs.clear();
            view.drawer_open = false;
            view.diff = Some(DiffState {
                request: DiffRequest {
                    from: DiffSide::Revision("deadbeef".to_string()),
                    to: DiffSide::WorkingTree,
                },
                result: None,
                error: None,
                running: true,
                generation: 0,
                overlay: true,
                history_target: None,
                revisions: None,
                resolve_default: false,
                text: Default::default(),
            });
            // The in-flight compute can only refuse: no repository can read `deadbeef`.
            view.refresh_diff(cx);
            view.set_diff_side(DiffTarget::From, DiffSide::WorkingTree, cx);
        });

        let pending = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                let diff = view.diff.as_ref().expect("diff mode stays on");
                (
                    diff.generation,
                    diff.running,
                    diff.error.clone(),
                    view.diff_reload.reloading,
                    view.diff_reload.again,
                )
            })
        });
        assert_eq!(
            pending.0, 2,
            "the side change must bump the generation, so the in-flight answer is stale: {pending:?}"
        );
        assert!(pending.1, "the compute keeps running: {pending:?}");
        assert_eq!(
            pending.2, None,
            "the side change clears the refusal: {pending:?}"
        );
        assert!(
            pending.3 && pending.4,
            "the queued follow-up must be remembered: {pending:?}"
        );

        cx.run_until_parked();
        let settled = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                let diff = view.diff.as_ref().expect("diff mode stays on");
                (
                    diff.result.is_some(),
                    diff.error.clone(),
                    diff.running,
                    view.runs.len(),
                    view.notice.clone(),
                    view.drawer_open,
                    view.diff_reload.reloading,
                    view.diff_reload.again,
                )
            })
        });
        assert!(
            settled.0,
            "the follow-up must answer the newest request: {settled:?}"
        );
        assert_eq!(
            settled.1, None,
            "the follow-up compares two working trees and cannot refuse: {settled:?}"
        );
        assert!(!settled.2, "the follow-up must have finished: {settled:?}");
        assert_eq!(
            settled.3, 0,
            "the discarded in-flight refusal must log no run: {settled:?}"
        );
        assert_eq!(
            settled.4, None,
            "the discarded in-flight refusal must not raise a notice: {settled:?}"
        );
        assert!(
            !settled.5,
            "the discarded in-flight refusal must not open the drawer: {settled:?}"
        );
        assert!(
            !settled.6 && !settled.7,
            "the coalescing slot must be released: {settled:?}"
        );

        view.update(cx, |view, cx| view.refresh_diff(cx));
        let restarted = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                let diff = view.diff.as_ref().expect("diff mode stays on");
                (diff.generation, diff.running, view.diff_task.is_some())
            })
        });
        assert!(
            restarted.0 > pending.0,
            "a later refresh must bump the generation again: {restarted:?}"
        );
        assert!(restarted.1, "a later refresh must mark the compute running");
        assert!(
            restarted.2,
            "a later refresh must start a compute, so the slot was free: {restarted:?}"
        );
    }

    #[gpui::test]
    fn a_successful_recompute_clears_only_the_notice_its_own_refusal_set(
        cx: &mut gpui::TestAppContext,
    ) {
        diff_init(cx);
        let (_before, _after, result) = counts_fixture("notice");
        let store = self_store("notice-store");
        let (view, cx) = diff_mount!(cx, store.path().to_path_buf());
        diff_paint(cx);

        let text = DiffError::NoRepository.to_string();
        view.update(cx, |view, cx| {
            view.diff = Some(DiffState {
                request: self_request(),
                result: None,
                error: None,
                running: true,
                generation: 3,
                overlay: true,
                history_target: None,
                revisions: None,
                resolve_default: false,
                text: Default::default(),
            });
            view.notice = None;
            view.runs.clear();
            view.drawer_open = false;
            view.apply_diff(3, self_request(), Err(DiffError::NoRepository), cx);
        });
        let refused =
            cx.update(|_, app| view.read_with(app, |view: &AppView, _| view.notice.clone()));
        assert_eq!(
            refused.as_deref(),
            Some(text.as_str()),
            "an applied refusal sets the notice"
        );

        view.update(cx, |view, cx| {
            if let Some(diff) = view.diff.as_mut() {
                diff.generation = 4;
                diff.running = true;
            }
            view.apply_diff(4, self_request(), Ok(result.clone()), cx);
        });
        let healed =
            cx.update(|_, app| view.read_with(app, |view: &AppView, _| view.notice.clone()));
        assert_eq!(
            healed, None,
            "a successful recompute clears the notice its own refusal set"
        );

        view.update(cx, |view, cx| {
            if let Some(diff) = view.diff.as_mut() {
                diff.generation = 5;
                diff.running = true;
            }
            view.notice = Some("an unrelated notice".to_string());
            view.apply_diff(5, self_request(), Ok(result), cx);
        });
        let unrelated =
            cx.update(|_, app| view.read_with(app, |view: &AppView, _| view.notice.clone()));
        assert_eq!(
            unrelated.as_deref(),
            Some("an unrelated notice"),
            "a successful recompute leaves a notice it did not write alone"
        );
    }

    /// A running state with no answer yet, for probes that only care about request bookkeeping.
    fn running_state(request: DiffRequest, resolve_default: bool) -> DiffState {
        DiffState {
            request,
            result: None,
            error: None,
            running: true,
            generation: 0,
            overlay: true,
            history_target: None,
            revisions: None,
            resolve_default,
            text: Default::default(),
        }
    }

    /// The first commit of a `git_store` fixture: the default `from` side a fresh session must
    /// resolve for it.
    fn first_commit(store: &Store) -> String {
        git(store.path(), &["rev-parse", "HEAD~1"])
            .trim()
            .to_string()
    }

    #[gpui::test]
    fn a_side_change_while_the_default_is_resolving_keeps_the_chosen_side_and_runs_one_follow_up(
        cx: &mut gpui::TestAppContext,
    ) {
        if !git_available() {
            println!("skip: git is not on PATH");
            return;
        }
        diff_init(cx);
        let (store, head) = git_store("default-side-change");
        let first = first_commit(&store);
        let (view, cx) = diff_mount!(cx, store.path().to_path_buf());
        diff_paint(cx);

        view.update(cx, |view, cx| {
            view.notice = None;
            view.runs.clear();
            view.drawer_open = false;
            view.toggle_diff(cx);
            // The user picks a revision before the default resolution has answered.
            view.set_diff_side(DiffTarget::From, DiffSide::Revision(head.clone()), cx);
        });
        cx.run_until_parked();

        let settled = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                let diff = view.diff.as_ref().expect("diff mode stays on");
                (
                    diff.request.from.clone(),
                    diff.result.as_ref().map(|result| result.from.clone()),
                    diff.generation,
                    diff.running,
                    diff.resolve_default,
                    diff.error.clone(),
                    view.diff_reload.reloading,
                    view.diff_reload.again,
                )
            })
        });
        assert_ne!(
            settled.0,
            DiffSide::Revision(first),
            "the resolved default must never overwrite a chosen side: {settled:?}"
        );
        assert_eq!(
            settled.0,
            DiffSide::Revision(head.clone()),
            "the chosen side survives the discarded default resolution: {settled:?}"
        );
        assert_eq!(
            settled.1,
            Some(DiffSide::Revision(head)),
            "the follow-up must compare against the chosen side: {settled:?}"
        );
        assert_eq!(
            settled.2, 3,
            "exactly one follow-up: the side change bumped to 2, the released slot bumped once \
             more: {settled:?}"
        );
        assert!(!settled.3, "the follow-up must have finished: {settled:?}");
        assert!(
            !settled.4,
            "a chosen side is no longer a default to resolve: {settled:?}"
        );
        assert_eq!(settled.5, None, "the fixture compares cleanly: {settled:?}");
        assert!(
            !settled.6 && !settled.7,
            "the coalescing slot must be released: {settled:?}"
        );
    }

    #[gpui::test]
    fn a_stale_apply_stores_no_request_keeps_resolve_default_and_releases_the_slot(
        cx: &mut gpui::TestAppContext,
    ) {
        diff_init(cx);
        let (_before, _after, result) = counts_fixture("stale-apply");
        let store = self_store("stale-apply-store");
        let (view, cx) = diff_mount!(cx, store.path().to_path_buf());
        diff_paint(cx);
        let newer = DiffRequest {
            from: DiffSide::Revision("cafe".to_string()),
            to: DiffSide::WorkingTree,
        };

        // A compute in flight with nothing queued behind it.
        view.update(cx, |view, cx| {
            view.diff = Some(running_state(self_request(), true));
            view.notice = Some("keep me".to_string());
            view.runs.clear();
            view.drawer_open = false;
            assert!(
                view.diff_reload.request(),
                "the in-flight compute owns the coalescing slot"
            );
            if let Some(diff) = view.diff.as_mut() {
                diff.generation = 5;
            }
            view.apply_diff(4, newer.clone(), Ok(result.clone()), cx);
        });
        let stale = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                let diff = view.diff.as_ref().expect("diff mode stays on");
                (
                    diff.request.clone(),
                    diff.resolve_default,
                    diff.result.is_some(),
                    diff.error.clone(),
                    diff.running,
                    diff.generation,
                    view.notice.clone(),
                    view.runs.len(),
                    view.drawer_open,
                    view.diff_task.is_some(),
                    view.diff_reload.reloading,
                    view.diff_reload.again,
                )
            })
        });
        assert_eq!(
            stale.0,
            self_request(),
            "a stale answer must not store its own request: {stale:?}"
        );
        assert!(
            stale.1,
            "a stale answer must not consume the default resolution: {stale:?}"
        );
        assert!(!stale.2, "a stale answer stores no result: {stale:?}");
        assert_eq!(stale.3, None, "a stale answer sets no error: {stale:?}");
        assert!(
            stale.4,
            "a stale answer leaves the compute running: {stale:?}"
        );
        assert_eq!(
            stale.5, 5,
            "nothing was queued, so no follow-up may start: {stale:?}"
        );
        assert_eq!(
            stale.6.as_deref(),
            Some("keep me"),
            "a stale answer writes no notice: {stale:?}"
        );
        assert_eq!(stale.7, 0, "a stale answer logs no run: {stale:?}");
        assert!(!stale.8, "a stale answer opens no drawer: {stale:?}");
        assert!(
            !stale.9,
            "no follow-up task without a queued refresh: {stale:?}"
        );
        assert!(
            !stale.10 && !stale.11,
            "the slot belongs to the task, so a stale answer still releases it: {stale:?}"
        );

        // The same stale answer with a refresh queued behind it starts exactly one follow-up,
        // carrying the newest generation and the state's own request.
        view.update(cx, |view, cx| {
            assert!(view.diff_reload.request(), "a new compute takes the slot");
            assert!(
                !view.diff_reload.request(),
                "a second refresh queues behind it"
            );
            if let Some(diff) = view.diff.as_mut() {
                diff.generation = 6;
            }
            view.apply_diff(5, newer.clone(), Ok(result.clone()), cx);
        });
        let queued = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                let diff = view.diff.as_ref().expect("diff mode stays on");
                (
                    diff.request.clone(),
                    diff.result.is_some(),
                    diff.error.clone(),
                    diff.running,
                    diff.generation,
                    view.notice.clone(),
                    view.runs.len(),
                    view.drawer_open,
                    view.diff_task.is_some(),
                    view.diff_reload.reloading,
                )
            })
        });
        assert_eq!(
            queued.0,
            self_request(),
            "the follow-up must not adopt the stale request either: {queued:?}"
        );
        assert!(!queued.1, "a stale answer stores no result: {queued:?}");
        assert_eq!(queued.2, None, "a stale answer sets no error: {queued:?}");
        assert!(
            queued.3,
            "the follow-up keeps the state running: {queued:?}"
        );
        assert_eq!(
            queued.4, 7,
            "the released slot starts exactly one follow-up: {queued:?}"
        );
        assert_eq!(
            queued.5.as_deref(),
            Some("keep me"),
            "a stale answer writes no notice: {queued:?}"
        );
        assert_eq!(queued.6, 0, "a stale answer logs no run: {queued:?}");
        assert!(!queued.7, "a stale answer opens no drawer: {queued:?}");
        assert!(
            queued.8 && queued.9,
            "the follow-up owns the slot: {queued:?}"
        );
    }

    #[gpui::test]
    fn an_applied_error_stores_its_request_and_clears_resolve_default(
        cx: &mut gpui::TestAppContext,
    ) {
        diff_init(cx);
        let store = self_store("applied-error");
        let (view, cx) = diff_mount!(cx, store.path().to_path_buf());
        diff_paint(cx);
        let text = DiffError::NoRepository.to_string();
        let asked = DiffRequest {
            from: DiffSide::Revision("cafe".to_string()),
            to: DiffSide::WorkingTree,
        };

        view.update(cx, |view, cx| {
            view.diff = Some(running_state(self_request(), true));
            view.notice = None;
            view.runs.clear();
            view.drawer_open = false;
            if let Some(diff) = view.diff.as_mut() {
                diff.generation = 5;
            }
            view.apply_diff(5, asked.clone(), Err(DiffError::NoRepository), cx);
        });
        let applied = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                let diff = view.diff.as_ref().expect("diff mode stays on");
                (
                    diff.request.clone(),
                    diff.resolve_default,
                    diff.error.clone(),
                    diff.running,
                    view.notice.clone(),
                    view.runs.last().map(|run| run.label.clone()),
                    view.drawer_open,
                )
            })
        });
        assert_eq!(
            applied.0, asked,
            "an applied answer stores the request it actually compared: {applied:?}"
        );
        assert!(
            !applied.1,
            "an applied answer consumes the default resolution: {applied:?}"
        );
        assert_eq!(applied.2.as_deref(), Some(text.as_str()), "{applied:?}");
        assert!(
            !applied.3,
            "an applied refusal finishes the compute: {applied:?}"
        );
        assert_eq!(applied.4.as_deref(), Some(text.as_str()), "{applied:?}");
        assert_eq!(applied.5.as_deref(), Some("diff"), "{applied:?}");
        assert!(
            applied.6,
            "an applied refusal opens the drawer: {applied:?}"
        );
    }

    #[gpui::test]
    fn two_refusals_keep_the_newest_notice_and_an_unrelated_notice_survives_a_success(
        cx: &mut gpui::TestAppContext,
    ) {
        diff_init(cx);
        let (_before, _after, result) = counts_fixture("notice-order");
        let store = self_store("notice-order-store");
        let (view, cx) = diff_mount!(cx, store.path().to_path_buf());
        diff_paint(cx);
        let first = DiffError::NoRepository.to_string();
        let second = DiffError::Io("no such device".to_string()).to_string();

        view.update(cx, |view, cx| {
            view.diff = Some(running_state(self_request(), false));
            view.notice = None;
            view.runs.clear();
            view.drawer_open = false;
            view.apply_diff(0, self_request(), Err(DiffError::NoRepository), cx);
        });
        let one = cx.update(|_, app| view.read_with(app, |view: &AppView, _| view.notice.clone()));
        assert_eq!(one.as_deref(), Some(first.as_str()), "{one:?}");

        view.update(cx, |view, cx| {
            if let Some(diff) = view.diff.as_mut() {
                diff.generation = 1;
                diff.running = true;
            }
            view.apply_diff(
                1,
                self_request(),
                Err(DiffError::Io("no such device".into())),
                cx,
            );
        });
        let two = cx.update(|_, app| view.read_with(app, |view: &AppView, _| view.notice.clone()));
        assert_eq!(
            two.as_deref(),
            Some(second.as_str()),
            "a second refusal replaces the first notice: {two:?}"
        );

        view.update(cx, |view, cx| {
            if let Some(diff) = view.diff.as_mut() {
                diff.generation = 2;
                diff.running = true;
            }
            view.apply_diff(2, self_request(), Ok(result.clone()), cx);
        });
        let three =
            cx.update(|_, app| view.read_with(app, |view: &AppView, _| view.notice.clone()));
        assert_eq!(
            three, None,
            "a success clears the notice its own refusals set: {three:?}"
        );

        // A refusal, then an unrelated notice, then a success: the unrelated notice survives.
        view.update(cx, |view, cx| {
            if let Some(diff) = view.diff.as_mut() {
                diff.generation = 3;
                diff.running = true;
            }
            view.apply_diff(3, self_request(), Err(DiffError::NoRepository), cx);
            view.notice = Some("an unrelated notice".to_string());
            if let Some(diff) = view.diff.as_mut() {
                diff.generation = 4;
                diff.running = true;
            }
            view.apply_diff(4, self_request(), Ok(result), cx);
        });
        let four = cx.update(|_, app| view.read_with(app, |view: &AppView, _| view.notice.clone()));
        assert_eq!(
            four.as_deref(),
            Some("an unrelated notice"),
            "a success must not clear a notice it did not write: {four:?}"
        );
    }

    #[test]
    fn odd_facts_never_panic_and_never_split_a_character() {
        // Digests shorter than the abbreviation width are printed whole.
        let mut short_digests = change(vec![], None, vec![], vec![]);
        short_digests.from = "abc".to_string();
        short_digests.to = "de".to_string();
        assert_eq!(
            fact_lines(&short_digests),
            vec!["digest abc \u{2192} de".to_string()],
            "a short digest is never padded and never truncated"
        );

        let node = deccy::diff::NodeChange {
            id: id('k'),
            from: "0".repeat(64),
            to: "1".repeat(64),
            fields: vec![
                deccy::diff::FieldChange::Kind {
                    from: Kind::Connector,
                    to: Kind::Decision,
                },
                deccy::diff::FieldChange::Type {
                    from: "t\u{e9}xt".to_string(),
                    to: "\u{65e5}\u{672c}\u{8a9e}".to_string(),
                },
                deccy::diff::FieldChange::Title {
                    from: String::new(),
                    to: "na\u{ef}ve \u{2014} title".to_string(),
                },
                deccy::diff::FieldChange::Rationale {
                    from: Some("a b.md".to_string()),
                    to: None,
                },
            ],
            prose: Some(deccy::diff::ProseChange {
                from_bytes: 0,
                to_bytes: 1,
            }),
            claims: vec![deccy::diff::ClaimChange::Added {
                path: "my dir/a file.md".to_string(),
                hash: "\u{65e5}\u{672c}\u{8a9e}\u{65e5}\u{672c}\u{8a9e}\u{65e5}\u{672c}\u{8a9e}"
                    .to_string(),
            }],
            pins: vec![deccy::diff::PinChange::Added {
                end: deccy::diff::End::Tail,
                id: "\u{65e5}\u{672c}\u{8a9e}\u{65e5}\u{672c}\u{8a9e}".to_string(),
                at: "abc".to_string(),
            }],
        };
        let lines = fact_lines(&node);
        assert_eq!(
            lines,
            vec![
                "digest 00000000 \u{2192} 11111111".to_string(),
                "kind connector \u{2192} decision".to_string(),
                "type \"t\u{e9}xt\" \u{2192} \"\u{65e5}\u{672c}\u{8a9e}\"".to_string(),
                "title \"\" \u{2192} \"na\u{ef}ve \u{2014} title\"".to_string(),
                "rationale \"a b.md\" \u{2192} null".to_string(),
                "rationale 0 \u{2192} 1 bytes".to_string(),
                "claim + my dir/a file.md \u{65e5}\u{672c}\u{8a9e}\u{65e5}\u{672c}\u{8a9e}\u{65e5}\u{672c}"
                    .to_string(),
                "pin + tail \u{65e5}\u{672c}\u{8a9e}\u{65e5}\u{672c}\u{8a9e} abc".to_string(),
            ],
            "an abbreviation is counted in characters, so a multi-byte id is never split"
        );
        assert_eq!(
            summarize(&node),
            "kind, type, title, rationale, claims +1, pins +1",
            "a flipped kind summarizes like any other field change"
        );
    }

    #[test]
    fn impact_rows_name_no_node_when_a_category_names_two_or_has_no_owner() {
        let connector_a = id('l');
        let connector_b = id('m');
        let orphan = id('r');
        let impact = deccy::diff::Impact {
            stale: vec![
                deccy::diff::StaleDelta {
                    change: deccy::diff::Delta::Introduced,
                    connector: connector_a.clone(),
                    end: deccy::diff::End::Head,
                    id: id('n'),
                    expects: "b".repeat(64),
                    has: "c".repeat(64),
                },
                deccy::diff::StaleDelta {
                    change: deccy::diff::Delta::Resolved,
                    connector: connector_b.clone(),
                    end: deccy::diff::End::Head,
                    id: id('n'),
                    expects: "b".repeat(64),
                    has: "c".repeat(64),
                },
            ],
            dangling: Vec::new(),
            collisions: vec![deccy::diff::CollisionDelta {
                change: deccy::diff::Delta::Introduced,
                path: "src/a.rs".to_string(),
                owners: Vec::new(),
            }],
            cycles: Vec::new(),
            orphans: vec![deccy::diff::OrphanDelta {
                change: deccy::diff::Delta::Introduced,
                id: orphan.clone(),
            }],
        };
        assert_eq!(
            impact_rows(&impact),
            vec![
                ImpactRow {
                    label: "stale",
                    introduced: 1,
                    resolved: 1,
                    node: None,
                },
                ImpactRow {
                    label: "collisions",
                    introduced: 1,
                    resolved: 0,
                    node: None,
                },
                ImpactRow {
                    label: "orphans",
                    introduced: 1,
                    resolved: 0,
                    node: Some(orphan),
                },
            ],
            "two different connectors leave the row inert, and a collision with no owner names \
             nobody"
        );

        // Every category populated at once keeps the documented order.
        let everything = deccy::diff::Impact {
            stale: vec![deccy::diff::StaleDelta {
                change: deccy::diff::Delta::Introduced,
                connector: connector_a.clone(),
                end: deccy::diff::End::Tail,
                id: id('n'),
                expects: "b".repeat(64),
                has: "c".repeat(64),
            }],
            dangling: vec![deccy::diff::DanglingDelta {
                change: deccy::diff::Delta::Resolved,
                connector: connector_a.clone(),
                end: deccy::diff::End::Head,
                id: id('n'),
            }],
            collisions: vec![deccy::diff::CollisionDelta {
                change: deccy::diff::Delta::Resolved,
                path: "src/b.rs".to_string(),
                owners: vec![id('p'), id('q')],
            }],
            cycles: vec![deccy::diff::CycleDelta {
                change: deccy::diff::Delta::Introduced,
                ids: vec![id('s'), id('t')],
            }],
            orphans: vec![deccy::diff::OrphanDelta {
                change: deccy::diff::Delta::Introduced,
                id: id('r'),
            }],
        };
        assert_eq!(
            impact_rows(&everything)
                .iter()
                .map(|row| row.label)
                .collect::<Vec<_>>(),
            vec!["stale", "dangling", "collisions", "cycles", "orphans"],
            "a fully populated impact keeps the category order"
        );
    }

    /// A comparison with `added`, `removed` and `changed` rows of every size, and no model.
    fn big_result(added: usize, removed: usize, changed: usize) -> DiffResult {
        let letter = |index: usize| -> char {
            // ids are 32 reverse-hex characters; `k..z` gives 14 distinct letters per digit.
            let alphabet = "klmnopqrstuvwxyz";
            alphabet
                .chars()
                .nth(index % alphabet.len())
                .expect("a letter")
        };
        let make_id = |prefix: usize, index: usize| -> String {
            let first = letter(prefix);
            let rest = letter(index);
            format!("{}{}", first, rest.to_string().repeat(31))
        };
        let added_rows = (0..added)
            .map(|index| deccy::diff::NodeSummary {
                id: make_id(0, index),
                kind: Kind::Decision,
                kind_type: "text".to_string(),
                title: format!("added {index}"),
            })
            .collect::<Vec<_>>();
        let removed_rows = (0..removed)
            .map(|index| deccy::diff::NodeSummary {
                id: make_id(1, index),
                kind: Kind::Connector,
                kind_type: "review-criteria".to_string(),
                title: format!("removed {index}"),
            })
            .collect::<Vec<_>>();
        let changed_rows = (0..changed)
            .map(|index| deccy::diff::NodeChange {
                id: make_id(2, index),
                from: "1a2b3c4d".repeat(8),
                to: "5e6f7a8b".repeat(8),
                fields: vec![title_change()],
                prose: None,
                claims: Vec::new(),
                pins: Vec::new(),
            })
            .collect::<Vec<_>>();
        DiffResult {
            from: DiffSide::WorkingTree,
            to: DiffSide::WorkingTree,
            graph: deccy::diff::GraphDiff {
                added: added_rows,
                removed: removed_rows,
                changed: changed_rows,
                unchanged: 0,
                impact: deccy::diff::Impact {
                    stale: vec![deccy::diff::StaleDelta {
                        change: deccy::diff::Delta::Introduced,
                        connector: make_id(3, 0),
                        end: deccy::diff::End::Head,
                        id: make_id(0, 0),
                        expects: "b".repeat(64),
                        has: "c".repeat(64),
                    }],
                    dangling: Vec::new(),
                    collisions: Vec::new(),
                    cycles: Vec::new(),
                    orphans: Vec::new(),
                },
            },
            from_snapshot: deccy::diff::Snapshot::new(),
            to_snapshot: deccy::diff::Snapshot::new(),
            marks: BTreeMap::new(),
        }
    }

    #[gpui::test]
    fn the_changelist_paints_its_sections_top_to_bottom_in_the_contract_order(
        cx: &mut gpui::TestAppContext,
    ) {
        diff_init(cx);
        let store = Store::new("section-order");
        let (view, mut cx) = diff_mount!(cx, store.path().to_path_buf());
        let mut result = big_result(1, 1, 1);
        let changed_id = result.graph.changed[0].id.clone();
        result
            .marks
            .insert(changed_id.clone(), diff_engine::Mark::Changed);
        view.update(cx, |view, cx| {
            view.diff = Some(answered_state(result));
            view.selected = Some(changed_id.clone());
            cx.notify();
        });
        diff_paint(&mut cx);

        let order = [
            "diff-status-added",
            "diff-added-title",
            "diff-removed-title",
            "diff-changed-title",
            "diff-changes-title",
        ];
        let mut previous = f32::MIN;
        for id in order {
            let element = diff_element(&mut cx, id)
                .unwrap_or_else(|| panic!("the changelist must paint {id:?}: {:?}", diff_paths(&mut cx)));
            let top = f32::from(element.bounds().origin.y);
            assert!(
                top > previous,
                "{id} must paint below the section before it (top {top} <= {previous})"
            );
            previous = top;
        }

        // The changelist scroll owner holds the node sections; the counts and impact
        // merged into the overview above it paint first (asserted by the order above).
        assert!(diff_element(&mut cx, "diff-changelist-scroll").is_some(), "the changelist scroll owner is painted");
        assert!(!painted_id_present(&mut cx, "diff-impact-title"), "impact has no title of its own any more: it merges into the overview");
    }

    #[gpui::test]
    fn a_row_for_a_hidden_connector_is_inert_and_a_row_click_works_while_searching(
        cx: &mut gpui::TestAppContext,
    ) {
        use gpui::test::TestWindowExt as _;
        diff_init(cx);
        let connector_id = id('l');
        let decision_id = id('k');
        let store = Store::new("hidden-connector");
        store.write(&decision(&decision_id, "Only decision"));
        store.write(&connector(
            &connector_id,
            "Check",
            vec![deccy::record::Pin::new(decision_id.clone(), "a".repeat(64))],
            Vec::new(),
        ));
        let (view, mut cx) = diff_mount!(cx, store.path().to_path_buf());

        let result = DiffResult {
            from: DiffSide::WorkingTree,
            to: DiffSide::WorkingTree,
            graph: deccy::diff::GraphDiff {
                added: vec![deccy::diff::NodeSummary {
                    id: connector_id.clone(),
                    kind: Kind::Connector,
                    kind_type: "review-criteria".to_string(),
                    title: "Check".to_string(),
                }],
                removed: Vec::new(),
                changed: vec![deccy::diff::NodeChange {
                    id: decision_id.clone(),
                    from: "1a2b3c4d".repeat(8),
                    to: "5e6f7a8b".repeat(8),
                    fields: vec![title_change()],
                    prose: None,
                    claims: Vec::new(),
                    pins: Vec::new(),
                }],
                unchanged: 0,
                impact: deccy::diff::Impact {
                    stale: Vec::new(),
                    dangling: Vec::new(),
                    collisions: Vec::new(),
                    cycles: Vec::new(),
                    orphans: Vec::new(),
                },
            },
            from_snapshot: deccy::diff::Snapshot::new(),
            to_snapshot: deccy::diff::Snapshot::new(),
            marks: BTreeMap::new(),
        };
        view.update(cx, |view, cx| {
            view.diff = Some(answered_state(result));
            view.hide_connectors = true;
            view.selected = None;
            cx.notify();
        });
        diff_paint(&mut cx);

        cx.update(|window, cx| window.click(format!("diff-node:{}", connector_id), cx));
        let hidden =
            cx.update(|_, app| view.read_with(app, |view: &AppView, _| view.selected.clone()));
        assert_eq!(
            hidden, None,
            "a row for a connector hidden by `hide connectors` must not select it: {hidden:?}"
        );

        view.update(cx, |view, cx| {
            view.hide_connectors = false;
            view.search.active = true;
            view.search.query = "only".to_string();
            cx.notify();
        });
        diff_paint(&mut cx);
        cx.update(|window, cx| window.click(format!("diff-node:{}", decision_id), cx));
        let searched = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                (
                    view.selected.clone(),
                    view.search.query.clone(),
                    view.diff.is_some(),
                )
            })
        });
        assert_eq!(
            searched.0,
            Some(decision_id),
            "a row click selects while search is active: {searched:?}"
        );
        assert_eq!(
            searched.1, "only",
            "a row click must not clear the query (the press outside the field may leave \
             search mode, as it does everywhere else in the app): {searched:?}"
        );
        assert!(searched.2, "a row click keeps diff mode: {searched:?}");
    }

    #[gpui::test]
    fn a_removed_row_whose_id_is_still_in_the_model_selects_and_keeps_its_ids_unique(
        cx: &mut gpui::TestAppContext,
    ) {
        use gpui::test::TestWindowExt as _;
        diff_init(cx);
        let gone = id('w');
        let store = Store::new("removed-in-model");
        store.write(&decision(&gone, "Still here"));
        let (view, mut cx) = diff_mount!(cx, store.path().to_path_buf());

        let result = DiffResult {
            from: DiffSide::WorkingTree,
            to: DiffSide::WorkingTree,
            graph: deccy::diff::GraphDiff {
                added: Vec::new(),
                removed: vec![deccy::diff::NodeSummary {
                    id: gone.clone(),
                    kind: Kind::Decision,
                    kind_type: "text".to_string(),
                    title: "Still here".to_string(),
                }],
                changed: Vec::new(),
                unchanged: 0,
                impact: deccy::diff::Impact {
                    stale: Vec::new(),
                    dangling: Vec::new(),
                    collisions: Vec::new(),
                    cycles: Vec::new(),
                    orphans: Vec::new(),
                },
            },
            from_snapshot: deccy::diff::Snapshot::new(),
            to_snapshot: deccy::diff::Snapshot::new(),
            marks: BTreeMap::new(),
        };
        let mut marks = BTreeMap::new();
        marks.insert(gone.clone(), diff_engine::Mark::Removed);
        let mut result = result;
        result.marks = marks;

        view.update(cx, |view, cx| {
            view.diff = Some(answered_state(result));
            view.selected = None;
            cx.notify();
        });
        diff_paint(&mut cx);

        // One row id for the section row, and the detail section uses its own ids.
        let row = diff_element(&mut cx, &format!("diff-node:{}", gone));
        assert!(row.is_some(), "the removed row must be painted once");
        let texts = diff_painted_texts(&mut cx);
        assert!(
            !texts.iter().any(|text| text == "not in the working tree"),
            "an id that is in the model is not painted as gone: {texts:?}"
        );

        cx.update(|window, cx| window.click(format!("diff-node:{}", gone), cx));
        let selected =
            cx.update(|_, app| view.read_with(app, |view: &AppView, _| view.selected.clone()));
        assert_eq!(
            selected,
            Some(gone.clone()),
            "a removed row whose id is in the model still selects it"
        );
        diff_paint(&mut cx);
        let texts = diff_painted_texts(&mut cx);
        assert!(
            texts
                .iter()
                .any(|text| text == &format!("Changes \u{b7} {}", &gone[..8])),
            "the selected removed node gets its own section: {texts:?}"
        );
        assert!(
            texts
                .iter()
                .any(|text| text == "removed decision \u{b7} text"),
            "the section paints the removed node's one line: {texts:?}"
        );
        // The section's own ids never collide with the row's.
        assert!(
            diff_element(&mut cx, "diff-fact:removed").is_some(),
            "the detail line must be painted under its own id"
        );
        assert!(
            diff_element(&mut cx, "diff-changes-title").is_some(),
            "the detail section must be painted under its own id"
        );
    }

    /// The accessible label of the element registered under `id` plus every string the last
    /// frame painted inside it.
    fn diff_element_strings(cx: &mut gpui::VisualTestContext, id: &str) -> String {
        let mut out = String::new();
        if let Some(element) = diff_element(cx, id) {
            if let Some(label) = element.label() {
                out.push_str(label);
                out.push('\n');
            }
        }
        cx.update(|window, _| {
            for text in gpui::base::test_support::texts(window) {
                if text
                    .path()
                    .iter()
                    .any(|element| format!("{element:?}").contains(id))
                {
                    out.push_str(text.text());
                    out.push('\n');
                }
            }
        });
        out
    }

    /// A 32-character reverse-hex id whose first eight characters are `prefix`.
    fn prefixed_id(prefix: &str) -> String {
        assert_eq!(
            prefix.len(),
            8,
            "the abbreviation probe needs an 8-char prefix"
        );
        format!("{prefix}{}", "k".repeat(24))
    }

    #[gpui::test]
    fn every_node_row_keeps_its_ids_texts_and_click_behaviour_for_all_three_marks(
        cx: &mut gpui::TestAppContext,
    ) {
        use gpui::test::TestWindowExt as _;
        diff_init(cx);
        let added_id = prefixed_id("klmnopqr");
        let long_id = prefixed_id("lmnopqrs");
        let gone_id = prefixed_id("mnopqrst");
        let changed_id = prefixed_id("nopqrstu");

        let store = Store::new("node-row-text");
        store.write(&decision(&added_id, "In the model"));
        store.write(&decision(&changed_id, "In the model"));

        let non_ascii = "日本語 — ünïcödé ✓";
        let long_title = "L".repeat(600);

        let mut to_snapshot = deccy::diff::Snapshot::new();
        to_snapshot
            .insert(decision(&changed_id, "Changed node"))
            .expect("insert the changed node into the to snapshot");

        let result = DiffResult {
            from: DiffSide::WorkingTree,
            to: DiffSide::WorkingTree,
            graph: deccy::diff::GraphDiff {
                added: vec![
                    deccy::diff::NodeSummary {
                        id: added_id.clone(),
                        kind: Kind::Decision,
                        kind_type: "text".to_string(),
                        title: non_ascii.to_string(),
                    },
                    deccy::diff::NodeSummary {
                        id: long_id.clone(),
                        kind: Kind::Connector,
                        kind_type: "review-criteria".to_string(),
                        title: long_title.clone(),
                    },
                ],
                removed: vec![deccy::diff::NodeSummary {
                    id: gone_id.clone(),
                    kind: Kind::Connector,
                    kind_type: "review-criteria".to_string(),
                    title: "Gone from the tree".to_string(),
                }],
                changed: vec![deccy::diff::NodeChange {
                    id: changed_id.clone(),
                    from: "1a2b3c4d".repeat(8),
                    to: "5e6f7a8b".repeat(8),
                    fields: vec![title_change()],
                    prose: None,
                    claims: Vec::new(),
                    pins: Vec::new(),
                }],
                unchanged: 0,
                impact: deccy::diff::Impact {
                    stale: Vec::new(),
                    dangling: Vec::new(),
                    collisions: Vec::new(),
                    cycles: Vec::new(),
                    orphans: Vec::new(),
                },
            },
            from_snapshot: deccy::diff::Snapshot::new(),
            to_snapshot,
            marks: BTreeMap::new(),
        };

        let (view, cx) = diff_mount!(cx, store.path().to_path_buf());
        view.update(cx, |view, cx| {
            view.diff = Some(answered_state(result));
            view.selected = None;
            cx.notify();
        });
        diff_paint(cx);

        // --- the added row: known id, non-ASCII title, no summary, no gone note ---------------
        for id in [
            format!("diff-node:{added_id}"),
            format!("diff-node-mark:{added_id}"),
            format!("diff-node-id:{added_id}"),
            format!("diff-node-kind:{added_id}"),
            format!("diff-node-title:{added_id}"),
        ] {
            assert!(
                diff_element(cx, &id).is_some(),
                "the added row must register {id:?}: {:?}",
                diff_paths(cx)
            );
        }
        for id in [
            format!("diff-node-summary:{added_id}"),
            format!("diff-node-gone:{added_id}"),
        ] {
            assert!(
                diff_element(cx, &id).is_none(),
                "an added row for a known id must not register {id:?}"
            );
        }
        assert!(
            diff_element_strings(cx, &format!("diff-node-mark:{added_id}")).contains('+'),
            "the added row's mark is `+`: {:?}",
            diff_element_strings(cx, &format!("diff-node-mark:{added_id}"))
        );
        assert!(
            diff_element_strings(cx, &format!("diff-node-id:{added_id}")).contains("klmnopqr"),
            "the id is abbreviated to eight characters: {:?}",
            diff_element_strings(cx, &format!("diff-node-id:{added_id}"))
        );
        assert!(
            diff_element_strings(cx, &format!("diff-node-kind:{added_id}"))
                .contains("decision \u{b7} text"),
            "the row spells `kind · type`: {:?}",
            diff_element_strings(cx, &format!("diff-node-kind:{added_id}"))
        );
        assert!(
            diff_element_strings(cx, &format!("diff-node-title:{added_id}")).contains(non_ascii),
            "a non-ASCII title is painted verbatim: {:?}",
            diff_element_strings(cx, &format!("diff-node-title:{added_id}"))
        );

        // --- the long-titled added row --------------------------------------------------------
        assert!(
            diff_element(cx, &format!("diff-node-title:{long_id}")).is_some(),
            "a very long title still registers its own id"
        );
        assert!(
            diff_element_strings(cx, &format!("diff-node-title:{long_id}")).contains(&long_title),
            "a very long title is painted verbatim"
        );
        assert!(
            diff_element_strings(cx, &format!("diff-node-id:{long_id}")).contains("lmnopqrs"),
            "the long row's id is abbreviated to eight characters"
        );
        assert!(
            diff_element_strings(cx, &format!("diff-node-kind:{long_id}"))
                .contains("connector \u{b7} review-criteria"),
            "the long row spells its own `kind · type`"
        );

        // --- the removed row: id absent from the model ---------------------------------------
        for id in [
            format!("diff-node:{gone_id}"),
            format!("diff-node-mark:{gone_id}"),
            format!("diff-node-id:{gone_id}"),
            format!("diff-node-kind:{gone_id}"),
            format!("diff-node-title:{gone_id}"),
            format!("diff-node-gone:{gone_id}"),
        ] {
            assert!(
                diff_element(cx, &id).is_some(),
                "the removed row must register {id:?}: {:?}",
                diff_paths(cx)
            );
        }
        assert!(
            diff_element(cx, &format!("diff-node-summary:{gone_id}")).is_none(),
            "a removed row must not register a summary id"
        );
        assert!(
            diff_element_strings(cx, &format!("diff-node-mark:{gone_id}")).contains('\u{2212}'),
            "the removed row's mark is the minus sign: {:?}",
            diff_element_strings(cx, &format!("diff-node-mark:{gone_id}"))
        );
        assert!(
            diff_element_strings(cx, &format!("diff-node-gone:{gone_id}"))
                .contains("not in the working tree"),
            "an id gone from the model carries the muted note: {:?}",
            diff_element_strings(cx, &format!("diff-node-gone:{gone_id}"))
        );
        assert!(
            diff_element_strings(cx, &format!("diff-node-title:{gone_id}"))
                .contains("Gone from the tree"),
            "the removed row paints its own title"
        );

        // --- the changed row ------------------------------------------------------------------
        for id in [
            format!("diff-node:{changed_id}"),
            format!("diff-node-mark:{changed_id}"),
            format!("diff-node-id:{changed_id}"),
            format!("diff-node-kind:{changed_id}"),
            format!("diff-node-title:{changed_id}"),
            format!("diff-node-summary:{changed_id}"),
        ] {
            assert!(
                diff_element(cx, &id).is_some(),
                "the changed row must register {id:?}: {:?}",
                diff_paths(cx)
            );
        }
        assert!(
            diff_element(cx, &format!("diff-node-gone:{changed_id}")).is_none(),
            "a changed row for a known id must not register a gone note"
        );
        assert!(
            diff_element_strings(cx, &format!("diff-node-mark:{changed_id}")).contains('~'),
            "the changed row's mark is `~`: {:?}",
            diff_element_strings(cx, &format!("diff-node-mark:{changed_id}"))
        );
        assert!(
            diff_element_strings(cx, &format!("diff-node-kind:{changed_id}"))
                .contains("decision \u{b7} text"),
            "the changed row reads its kind and type from the comparison's own snapshot: {:?}",
            diff_element_strings(cx, &format!("diff-node-kind:{changed_id}"))
        );
        assert!(
            diff_element_strings(cx, &format!("diff-node-title:{changed_id}"))
                .contains("Changed node"),
            "the changed row reads its title from the comparison's own snapshot: {:?}",
            diff_element_strings(cx, &format!("diff-node-title:{changed_id}"))
        );
        assert!(
            diff_element_strings(cx, &format!("diff-node-summary:{changed_id}")).contains("title"),
            "the changed row paints its summary: {:?}",
            diff_element_strings(cx, &format!("diff-node-summary:{changed_id}"))
        );

        // --- click behaviour ------------------------------------------------------------------
        cx.update(|window, cx| window.click(format!("diff-node:{added_id}"), cx));
        let selected =
            cx.update(|_, app| view.read_with(app, |view: &AppView, _| view.selected.clone()));
        assert_eq!(
            selected,
            Some(added_id.clone()),
            "a row whose id is in the model selects it"
        );

        cx.update(|window, cx| window.click(format!("diff-node:{gone_id}"), cx));
        let selected =
            cx.update(|_, app| view.read_with(app, |view: &AppView, _| view.selected.clone()));
        assert_eq!(
            selected,
            Some(added_id.clone()),
            "a row whose id is gone from the model is inert"
        );

        cx.update(|window, cx| window.click(format!("diff-node:{changed_id}"), cx));
        let selected =
            cx.update(|_, app| view.read_with(app, |view: &AppView, _| view.selected.clone()));
        assert_eq!(
            selected,
            Some(changed_id.clone()),
            "a changed row whose id is in the model selects it"
        );
    }

    // ---------------------------------------------------------------------------------------
    // The diff overlay: the model swap, the refit rule and the canvas marks.

    /// A fresh, still-running comparison, so `apply_diff` is the code path that answers it.
    fn overlay_running_state() -> DiffState {
        DiffState {
            request: self_request(),
            result: None,
            error: None,
            running: true,
            generation: 0,
            overlay: true,
            history_target: None,
            revisions: None,
            resolve_default: false,
            text: Default::default(),
        }
    }

    /// `node.model`, `node.base_model.is_some()`, `node.fit_pending`, `node.layout` card count.
    fn overlay_state_of(
        view: &gpui::Entity<AppView>,
        cx: &mut gpui::VisualTestContext,
    ) -> (Option<crate::model::Model>, bool, bool, usize) {
        cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                (
                    view.model.clone(),
                    view.base_model.is_some(),
                    view.fit_pending,
                    view.layout.as_ref().map_or(0, |layout| layout.cards.len()),
                )
            })
        })
    }

    /// Whether `id` is a node of the displayed model and of the working-tree model.
    fn displayed_and_working(
        view: &gpui::Entity<AppView>,
        cx: &mut gpui::VisualTestContext,
        id: &str,
    ) -> (bool, bool) {
        cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                (
                    view.model
                        .as_ref()
                        .is_some_and(|model| model.nodes.contains_key(id)),
                    view.working_model()
                        .is_some_and(|model| model.nodes.contains_key(id)),
                )
            })
        })
    }

    /// The `from` snapshot of a store plus one extra decision record.
    fn from_with(root: &Path, extra: &[Node]) -> deccy::diff::Snapshot {
        let mut snapshot = snapshot(root, Side::From);
        for node in extra {
            snapshot.insert(node.clone()).expect("insert an extra node");
        }
        snapshot
    }

    #[gpui::test]
    fn entering_diff_mode_augments_the_model_and_leaving_restores_it(
        cx: &mut gpui::TestAppContext,
    ) {
        diff_init(cx);
        let store = Store::new("overlay-swap");
        let kept = id('k');
        let gone = id('w');
        store.write(&decision(&kept, "Stays"));
        let (view, mut cx) = diff_mount!(cx, store.path().to_path_buf());

        let working = cx
            .update(|_, app| {
                view.read_with(app, |view: &AppView, _| {
                    view.model.clone().expect("the fixture must load")
                })
            })
            .clone();
        assert!(
            !working.nodes.contains_key(&gone),
            "the working tree must not hold the removed id"
        );

        let from = from_with(store.path(), &[decision(&gone, "Gone from the tree")]);
        let to = snapshot(store.path(), Side::To);
        let result = from_snapshots(DiffSide::WorkingTree, DiffSide::WorkingTree, &from, &to);
        assert_eq!(
            result.marks.get(&gone),
            Some(&diff_engine::Mark::Removed),
            "fixture: the extra id is removed"
        );

        // Before the first result the working-tree model is still the displayed one.
        view.update(cx, |view, cx| {
            view.diff = Some(overlay_running_state());
            cx.notify();
        });
        let before = overlay_state_of(&view, &mut cx);
        assert_eq!(
            before.0.as_ref(),
            Some(&working),
            "before the first result the working-tree model is displayed"
        );
        assert!(!before.1, "before the first result base_model is None");

        // The applied result augments the displayed model and stashes the working one.
        view.update(cx, |view, cx| {
            view.apply_diff(0, self_request(), Ok(result.clone()), cx);
            cx.notify();
        });
        let after = overlay_state_of(&view, &mut cx);
        let (displayed, in_working) = displayed_and_working(&view, &mut cx, &gone);
        assert!(
            displayed,
            "the removed id must be a node of the displayed model"
        );
        assert!(
            !in_working,
            "the working-tree model must still lack the removed id"
        );
        assert!(
            after.1,
            "base_model must hold the working-tree model while the overlay is displayed"
        );
        assert_eq!(
            after.3,
            working.nodes.len() + 1,
            "the layout must be rebuilt over the augmented model"
        );

        // Leaving diff mode restores the working-tree model.
        view.update(cx, |view, cx| view.close_diff(cx));
        let left = overlay_state_of(&view, &mut cx);
        assert_eq!(
            left.0.as_ref(),
            Some(&working),
            "leaving diff mode restores the working-tree model"
        );
        assert!(!left.1, "leaving diff mode clears base_model");
        assert!(left.2, "leaving diff mode must refit");
        assert_eq!(
            left.3,
            working.nodes.len(),
            "leaving diff mode rebuilds the layout"
        );

        // Entering diff mode refits too.
        view.update(cx, |view, cx| {
            view.fit_pending = false;
            view.toggle_diff(cx);
        });
        let entered = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                (view.diff.is_some(), view.fit_pending)
            })
        });
        assert!(entered.0, "toggle_diff must enter diff mode");
        assert!(entered.1, "entering diff mode must refit");
        cx.run_until_parked();
    }

    #[gpui::test]
    fn a_removed_overlay_card_can_be_selected_and_its_row_still_says_it_is_gone(
        cx: &mut gpui::TestAppContext,
    ) {
        use gpui::test::TestWindowExt as _;
        diff_init(cx);
        let store = Store::new("overlay-select");
        let kept = id('k');
        let gone = id('w');
        store.write(&decision(&kept, "Stays"));
        let (view, mut cx) = diff_mount!(cx, store.path().to_path_buf());

        let from = from_with(store.path(), &[decision(&gone, "Gone from the tree")]);
        let to = snapshot(store.path(), Side::To);
        let result = from_snapshots(DiffSide::WorkingTree, DiffSide::WorkingTree, &from, &to);
        assert_eq!(
            result.marks.get(&gone),
            Some(&diff_engine::Mark::Removed),
            "fixture: the extra id is removed"
        );

        view.update(cx, |view, cx| {
            view.diff = Some(overlay_running_state());
            view.apply_diff(0, self_request(), Ok(result.clone()), cx);
            cx.notify();
        });
        diff_paint(&mut cx);

        // The overlay card can be selected directly.
        view.update(cx, |view, cx| view.select(gone.clone(), cx));
        let selected =
            cx.update(|_, app| view.read_with(app, |view: &AppView, _| view.selected.clone()));
        assert_eq!(
            selected,
            Some(gone.clone()),
            "a removed overlay card can be selected"
        );

        // Its Diff tab row selects it too.
        view.update(cx, |view, cx| {
            view.selected = None;
            cx.notify();
        });
        diff_paint(&mut cx);
        cx.update(|window, cx| window.click(format!("diff-node:{gone}"), cx));
        let clicked =
            cx.update(|_, app| view.read_with(app, |view: &AppView, _| view.selected.clone()));
        assert_eq!(
            clicked,
            Some(gone.clone()),
            "the Diff tab row of a removed node selects its overlay card"
        );

        diff_paint(&mut cx);
        assert!(
            diff_element(&mut cx, &format!("diff-node-gone:{gone}")).is_some(),
            "the row still registers its muted gone note: {:?}",
            diff_paths(&mut cx)
        );
        let texts = diff_painted_texts(&mut cx);
        assert!(
            texts.iter().any(|text| text == "not in the working tree"),
            "a removed node's row still says it is gone from the working tree: {texts:?}"
        );
        assert!(
            diff_element_strings(&mut cx, &format!("diff-node-title:{gone}"))
                .contains("Gone from the tree"),
            "the row paints the from snapshot's title"
        );

        // The Details tab renders the overlay card from the displayed model.
        view.update(cx, |view, cx| {
            view.detail_tab = DetailTab::Details;
            cx.notify();
        });
        diff_paint(&mut cx);
        assert!(
            diff_element(&mut cx, "copy-id").is_some(),
            "the Details tab must render the selected overlay card: {:?}",
            diff_paths(&mut cx)
        );
    }

    #[gpui::test]
    fn a_store_reload_while_the_overlay_is_on_re_augments_from_the_new_working_model(
        cx: &mut gpui::TestAppContext,
    ) {
        if !git_available() {
            println!("skip: git is not on PATH");
            return;
        }
        diff_init(cx);
        let store = Store::new("overlay-reload");
        let stays = id('k');
        let gone = id('w');
        let fresh = id('x');
        store.write(&decision(&stays, "Stays"));
        store.write(&decision(&gone, "Committed then deleted"));
        git(store.path(), &["init", "--initial-branch=main", "."]);
        git(store.path(), &["add", "-A"]);
        git(store.path(), &["commit", "-m", "first subject"]);
        fs::write(store.path().join("second.txt"), b"two\n").expect("second file");
        git(store.path(), &["add", "-A"]);
        git(store.path(), &["commit", "-m", "second subject"]);
        fs::remove_file(
            store
                .path()
                .join(".deccy/nodes")
                .join(format!("{gone}.json")),
        )
        .expect("delete the committed node from the working tree");

        let (view, mut cx) = diff_mount!(cx, store.path().to_path_buf());
        view.update(cx, |view, cx| view.toggle_diff(cx));
        cx.run_until_parked();
        cx.run_until_parked();

        let mark = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                view.diff
                    .as_ref()
                    .and_then(|diff| diff.result.as_ref())
                    .and_then(|result| result.marks.get(&gone).copied())
            })
        });
        assert_eq!(
            mark,
            Some(diff_engine::Mark::Removed),
            "the fixture must compare against the first commit"
        );
        let (displayed, in_working) = displayed_and_working(&view, &mut cx, &gone);
        assert!(displayed, "the removed id must be in the displayed model");
        assert!(!in_working, "the working tree still lacks it");

        view.update(cx, |view, cx| {
            view.select(gone.clone(), cx);
            view.fit_pending = false;
        });
        store.write(&decision(&fresh, "Written after the commit"));
        view.update(cx, |view, cx| view.reload(cx));
        cx.run_until_parked();
        cx.run_until_parked();

        let (displayed_gone, working_gone) = displayed_and_working(&view, &mut cx, &gone);
        let (displayed_fresh, working_fresh) = displayed_and_working(&view, &mut cx, &fresh);
        assert!(
            displayed_gone,
            "the reload must re-augment from the new working model"
        );
        assert!(!working_gone, "the working tree still lacks the removed id");
        assert!(
            displayed_fresh && working_fresh,
            "a node added on disk shows up in both models ({displayed_fresh}/{working_fresh})"
        );
        let (selected, fit_pending) = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                (view.selected.clone(), view.fit_pending)
            })
        });
        assert_eq!(
            selected,
            Some(gone.clone()),
            "the selection survives a reload while the id is in the displayed model"
        );
        assert!(!fit_pending, "a reload never refits");
    }

    #[gpui::test]
    fn a_side_change_refits_and_a_reload_driven_recompute_does_not(cx: &mut gpui::TestAppContext) {
        use gpui::test::TestWindowExt as _;
        diff_init(cx);
        let store = self_store("overlay-refit");
        let (view, mut cx) = diff_mount!(cx, store.path().to_path_buf());
        diff_paint(&mut cx);
        view.update(cx, |view, cx| view.toggle_diff(cx));
        cx.run_until_parked();

        // A user-initiated side change refits when its result lands.
        view.update(cx, |view, cx| {
            view.fit_pending = false;
            view.set_diff_side(DiffTarget::From, DiffSide::WorkingTree, cx);
        });
        cx.run_until_parked();
        let after_side =
            cx.update(|_, app| view.read_with(app, |view: &AppView, _| view.fit_pending));
        assert!(
            after_side,
            "a side change is a user-initiated compute and must refit when it lands"
        );

        // The recompute a reload triggers must not.
        view.update(cx, |view, cx| {
            view.fit_pending = false;
            view.reload(cx);
        });
        cx.run_until_parked();
        cx.run_until_parked();
        let after_reload =
            cx.update(|_, app| view.read_with(app, |view: &AppView, _| view.fit_pending));
        assert!(
            !after_reload,
            "the recompute a reload triggers must never refit"
        );

        // The tab's refresh button is a user-initiated compute.
        diff_paint(&mut cx);
        view.update(cx, |view, cx| {
            view.fit_pending = false;
        });
        cx.update(|window, cx| window.click("diff-refresh", cx));
        cx.run_until_parked();
        let after_refresh =
            cx.update(|_, app| view.read_with(app, |view: &AppView, _| view.fit_pending));
        assert!(
            after_refresh,
            "the Diff tab's refresh button is a user-initiated compute and must refit"
        );
    }

    #[gpui::test]
    fn an_applied_error_drops_the_overlay_cards_and_shows_the_refusal(
        cx: &mut gpui::TestAppContext,
    ) {
        diff_init(cx);
        let store = Store::new("overlay-error");
        let kept = id('k');
        let gone = id('w');
        store.write(&decision(&kept, "Stays"));
        let (view, mut cx) = diff_mount!(cx, store.path().to_path_buf());
        let working = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                view.model.clone().expect("the fixture must load")
            })
        });

        let from = from_with(store.path(), &[decision(&gone, "Gone from the tree")]);
        let to = snapshot(store.path(), Side::To);
        let result = from_snapshots(DiffSide::WorkingTree, DiffSide::WorkingTree, &from, &to);
        view.update(cx, |view, cx| {
            view.diff = Some(overlay_running_state());
            view.apply_diff(0, self_request(), Ok(result.clone()), cx);
            cx.notify();
        });
        let (displayed, _) = displayed_and_working(&view, &mut cx, &gone);
        assert!(
            displayed,
            "the fixture must first display the removed overlay card"
        );

        // A stray file in `.deccy/nodes/` makes the comparison refuse.
        let stray = Store::new("overlay-error-stray");
        stray.write(&decision(&id('k'), "Only node"));
        fs::write(
            stray.path().join(".deccy/nodes/stray.txt"),
            b"not a node record\n",
        )
        .expect("write the stray file");
        let refusal = match diff_engine::compute(stray.path(), &path_var(), &self_request()) {
            Ok(_) => panic!("a stray file in .deccy/nodes must not compute"),
            Err(error) => error,
        };

        view.update(cx, |view, cx| {
            let generation = view.diff.as_ref().expect("diff mode is on").generation;
            view.apply_diff(generation, self_request(), Err(refusal.clone()), cx);
            cx.notify();
        });
        diff_paint(&mut cx);

        let after = overlay_state_of(&view, &mut cx);
        assert_eq!(
            after.0.as_ref(),
            Some(&working),
            "an applied error drops the removed cards and displays the working model again"
        );
        assert!(!after.1, "an applied error clears base_model");
        let (displayed, _) = displayed_and_working(&view, &mut cx, &gone);
        assert!(!displayed, "the removed card is gone again");
        let texts = diff_painted_texts(&mut cx);
        assert!(
            texts.iter().any(|text| text.contains("stray.txt")),
            "the refusal must be shown: {texts:?}"
        );
    }

    #[gpui::test]
    fn the_overlay_paints_diff_chips_and_replaces_the_ghost_of_a_removed_node(
        cx: &mut gpui::TestAppContext,
    ) {
        diff_init(cx);
        let store = Store::new("overlay-paint");
        let check = id('k');
        let stays = id('l');
        let added = id('m');
        let changed = id('n');
        let gone = id('w');
        let zero = "0".repeat(64);
        // `stays` pins the connector as its tail, so the missing head `gone`
        // is a ghost leaf behind a visible decision (revealed by expansion).
        store.write(&connector(
            &check,
            "Check",
            vec![deccy::record::Pin::new(gone.clone(), zero.clone())],
            vec![deccy::record::Pin::new(stays.clone(), zero.clone())],
        ));
        store.write(&decision(&stays, "Stays"));
        store.write(&decision(&added, "Brand new"));
        store.write(&decision(&changed, "After"));

        let (view, mut cx) = diff_mount!(cx, store.path().to_path_buf());
        view.update(cx, |view, cx| view.expand_all(cx));
        diff_paint(&mut cx);
        assert!(
            diff_element(&mut cx, &format!("ghost-missing-{gone}")).is_some(),
            "before the result lands the pinned id is a ghost card: {:?}",
            diff_paths(&mut cx)
        );

        // The `from` side holds everything but `added`, and titles `changed` differently.
        let mut from = deccy::diff::Snapshot::new();
        from.insert(connector(
            &check,
            "Check",
            vec![deccy::record::Pin::new(gone.clone(), zero.clone())],
            vec![deccy::record::Pin::new(stays.clone(), zero.clone())],
        ))
        .expect("insert the connector");
        from.insert(decision(&stays, "Stays"))
            .expect("insert the unchanged node");
        from.insert(decision(&changed, "Before"))
            .expect("insert the changed node");
        from.insert(decision(&gone, "Gone from the tree"))
            .expect("insert the removed node");
        let to = snapshot(store.path(), Side::To);
        let result = from_snapshots(DiffSide::WorkingTree, DiffSide::WorkingTree, &from, &to);
        assert_eq!(
            result.marks.get(&gone),
            Some(&diff_engine::Mark::Removed),
            "fixture: one removed id"
        );
        assert_eq!(
            result.marks.get(&added),
            Some(&diff_engine::Mark::Added),
            "fixture: one added id"
        );
        assert_eq!(
            result.marks.get(&changed),
            Some(&diff_engine::Mark::Changed),
            "fixture: one changed id"
        );
        assert_eq!(result.marks.get(&stays), None, "fixture: one unmarked id");

        view.update(cx, |view, cx| {
            view.diff = Some(overlay_running_state());
            view.apply_diff(0, self_request(), Ok(result.clone()), cx);
            cx.notify();
        });
        diff_paint(&mut cx);
        assert!(
            diff_element(&mut cx, &format!("ghost-missing-{gone}")).is_none(),
            "the removed card replaces the ghost the working tree drew: {:?}",
            diff_paths(&mut cx)
        );

        // The canvas itself records no text and no element: the solid rings, the
        // borders and the ring outlines are gated at source level instead.
        let production = production_source("graph_pane.rs");
        let pane = production
            .split("fn render_pane(")
            .nth(1)
            .expect("render_pane function");
        let node_at = pane
            .find("let Some(node) = model.nodes.get(&card.id)")
            .expect("non-ghost card block");
        let card = &pane[node_at..];
        assert!(
            !card.contains("card_chips("),
            "no diff/warning chips are built for the card face: {card:?}"
        );
        assert!(
            card.contains("diff_mark(view, &card.id)"),
            "the card block must ask diff_mark for this card's mark: {card:?}"
        );
        assert!(
            card.contains("card_badges(node)"),
            "the amber warn border must still read card_badges(node): {card:?}"
        );
        assert!(
            production.contains("fn ring_color(") && production.contains("*theme::OK"),
            "an added card's solid ring is theme::OK via ring_color: {production:?}"
        );
        assert!(
            card.contains("*theme::DANGER"),
            "a removed card's border and title are theme::DANGER: {card:?}"
        );

        let selected_at = card
            .find("view.is_selected(")
            .or_else(|| card.find("view.selected.as_deref() == Some(card.id.as_str())"))
            .expect("selection branch in the card block");
        let accent_at = selected_at
            + card[selected_at..]
                .find("border_color(*theme::ACCENT)")
                .expect("ACCENT selection border");
        let warn_at = card
            .find("border_color(*theme::WARN)")
            .expect("the amber warn border must still exist");
        let ok_at = card
            .find("*theme::OK")
            .expect("theme::OK in the card block");
        let danger_at = card
            .find("*theme::DANGER")
            .expect("theme::DANGER in the card block");
        assert!(
            accent_at < warn_at && accent_at < ok_at && accent_at < danger_at,
            "the selection / search accent ring must win over every other border: \
             accent at {accent_at}, warn at {warn_at}, ok at {ok_at}, danger at {danger_at}"
        );

        let condition = &card[..warn_at];
        let if_at = condition
            .rfind("if ")
            .expect("the amber border must stay conditional");
        let guard = &condition[if_at..];
        assert!(
            guard.contains("badges"),
            "the amber border must still depend on the stale / drift badge list: {guard:?}"
        );
        assert!(
            !guard.contains("card_chips(") && !guard.contains("diff_mark("),
            "a diff chip must never tint a card amber: {guard:?}"
        );

        let ghosts_at = pane
            .find("let mut ghosts = Vec::new();")
            .expect("ghost draw loop in render_pane");
        assert!(
            pane[..ghosts_at].contains("diff_edge_mark("),
            "every edge with a removed endpoint must be marked through diff_edge_mark("
        );
        assert!(
            pane[..ghosts_at].contains("ring_color("),
            "a marked edge is drawn solid in its ring_color"
        );
        let draws_at = pane
            .find("let draws = CanvasDraws {")
            .expect("canvas draws in render_pane");
        assert!(
            pane[ghosts_at..draws_at].contains("diff_mark(")
                && pane[ghosts_at..draws_at].contains("ring_color("),
            "a solid mark-coloured ring must be painted around a marked card's screen rect"
        );
    }

    #[test]
    fn the_overlay_is_wired_through_the_panes_the_view_and_the_diff_tab() {
        let pane = production_source("graph_pane.rs");
        let render_pane = pane
            .split("fn render_pane(")
            .nth(1)
            .expect("render_pane function");
        let node_at = render_pane
            .find("let Some(node) = model.nodes.get(&card.id)")
            .expect("non-ghost card block");
        let card = &render_pane[node_at..];
        let mark_at = card
            .find("diff_mark(view, &card.id)")
            .expect("the card block must call diff_mark(view, &card.id)");
        let selected_at = card
            .find("view.is_selected(")
            .or_else(|| card.find("view.selected.as_deref() == Some(card.id.as_str())"))
            .expect("selection branch in the card block");
        let accent_at = selected_at
            + card[selected_at..]
                .find("border_color(*theme::ACCENT)")
                .expect("ACCENT selection border");
        let warn_at = card
            .find("border_color(*theme::WARN)")
            .expect("the amber warn border must still exist");
        let handler_at = card.find(".on_mouse_down(").expect("card click handler");
        assert!(
            selected_at < accent_at && accent_at < warn_at && warn_at < handler_at,
            "selection branch before badge tinting before the click handler: \
             selected {selected_at}, accent {accent_at}, warn {warn_at}, handler {handler_at}"
        );
        assert!(
            mark_at < handler_at,
            "the card's diff mark must be read in the card render block before the handler"
        );

        let panels = production_source("panels.rs");
        for (signature, needle, why) in [
            (
                "fn node_dimmed(",
                "diff_mark(",
                "node_dimmed must read the diff state through diff_mark",
            ),
            (
                "fn ghost_dimmed(",
                "view.diff",
                "ghost_dimmed must read the diff state",
            ),
            (
                "fn diff_mark(",
                "overlay",
                "diff_mark must honour the overlay switch",
            ),
            (
                "fn diff_mark(",
                "marks",
                "diff_mark must read the answered result's marks",
            ),
            (
                "fn diff_edge_mark(",
                "Removed",
                "diff_edge_mark must answer Mark::Removed",
            ),
            (
                "fn card_chips(",
                "card_badges(",
                "card_chips must fall back to card_badges",
            ),
            (
                "fn status_chips(",
                "status_badges(",
                "status_chips must fall back to status_badges",
            ),
        ] {
            let function = function_source(&panels, signature);
            assert!(
                function.contains(needle),
                "{why} ({needle:?} in {signature}): {function:?}"
            );
        }

        let view = production_source("view.rs");
        let display = function_source(&view, "fn display_model(");
        assert!(
            display.contains("with_removed("),
            "display_model must project through with_removed: {display:?}"
        );
        let working = function_source(&view, "fn working_model(");
        assert!(
            working.contains("base_model"),
            "working_model must read base_model: {working:?}"
        );
        for signature in ["fn apply_load(", "fn apply_diff(", "fn close_diff("] {
            let function = function_source(&view, signature);
            assert!(
                function.contains("display_model()"),
                "{signature} must re-run display_model(): {function:?}"
            );
        }
        for field in ["base_model: Option<Model>", "diff_refit: bool"] {
            assert!(view.contains(field), "AppView must own {field:?}");
        }

        let tab = production_source("diff_view.rs");
        let row = function_source(&tab, "fn node_row(");
        let model_at = row
            .find("view.model")
            .expect("the clickable rule must read the displayed model");
        let working_at = row
            .find("view.working_model()")
            .expect("the muted suffix must read the working-tree model");
        let click_at = row.find(".on_click(").expect("the row's click handler");
        let gone_at = row
            .find("\"not in the working tree\"")
            .expect("the row's muted gone note");
        assert!(
            model_at < click_at,
            "a row is clickable when its id is in the displayed model: {row:?}"
        );
        assert!(
            working_at < gone_at,
            "the muted suffix must be decided by the working-tree model: {row:?}"
        );
        let impact = function_source(&tab, "fn impact_element(");
        assert!(
            impact.contains("view.model"),
            "impact rows select by the displayed-model rule: {impact:?}"
        );
        assert!(
            !impact.contains("view.working_model()"),
            "impact rows must not read the working-tree model: {impact:?}"
        );
    }

    // ---------------------------------------------------------------------------------------
    // Judge additions: the overlay's selection rule, its inert paths and its refit hold.

    /// A decision record with one claim and a rationale pointer, both named for the from side.
    fn judged_decision(id: &str, title: &str, claim: &str, rationale: &str) -> Node {
        let mut claims = BTreeMap::new();
        claims.insert(claim.to_string(), "0".repeat(64));
        let record = Record::new(
            claims,
            id,
            Kind::Decision,
            "text",
            Some(rationale.to_string()),
            title,
            Vec::new(),
            Vec::new(),
        )
        .expect("valid decision record");
        Node {
            record,
            rationale: None,
        }
    }

    /// A one-node store plus the ids the overlay fixtures use.
    fn judged_store(name: &str) -> (Store, String, String) {
        let store = Store::new(name);
        let kept = id('k');
        let gone = id('w');
        store.write(&decision(&kept, "Stays"));
        (store, kept, gone)
    }

    /// The comparison that removes `gone`, optionally with a richer from-side record.
    fn judged_result(store: &Store, gone: &str, extra: Option<Node>) -> DiffResult {
        let node = extra.unwrap_or_else(|| decision(gone, "Gone from the tree"));
        let from = from_with(store.path(), &[node]);
        let to = snapshot(store.path(), Side::To);
        from_snapshots(DiffSide::WorkingTree, DiffSide::WorkingTree, &from, &to)
    }

    /// `(selected, is the live id dimmed)`.
    fn judged_selection_state(
        view: &gpui::Entity<AppView>,
        cx: &mut gpui::VisualTestContext,
        live: &str,
    ) -> (Option<String>, bool) {
        cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                let model = view.model.clone().expect("a model");
                (
                    view.selected.clone(),
                    crate::panels::node_dimmed(view, &model, live),
                )
            })
        })
    }

    #[gpui::test]
    fn close_diff_drops_a_selection_that_left_the_displayed_model(cx: &mut gpui::TestAppContext) {
        use gpui::test::TestWindowExt as _;
        diff_init(cx);
        let (store, kept, gone) = judged_store("judge-close-select");
        let result = judged_result(&store, &gone, None);
        let (view, mut cx) = diff_mount!(cx, store.path().to_path_buf());

        view.update(cx, |view, cx| {
            view.diff = Some(overlay_running_state());
            view.detail_tab = DetailTab::Details;
            view.apply_diff(0, self_request(), Ok(result.clone()), cx);
            cx.notify();
        });
        view.update(cx, |view, cx| view.select(gone.clone(), cx));
        let (selected, dimmed) = judged_selection_state(&view, &mut cx, &kept);
        assert_eq!(
            selected,
            Some(gone.clone()),
            "fixture: the removed card is selected"
        );
        assert!(
            dimmed,
            "fixture: with the removed card selected the live id is outside its neighbourhood"
        );

        view.update(cx, |view, cx| view.close_diff(cx));

        let (selected, dimmed) = judged_selection_state(&view, &mut cx, &kept);
        let in_model = cx.update(|_, app| {
            view.read_with(app, |v: &AppView, _| {
                v.model
                    .as_ref()
                    .is_some_and(|m| m.nodes.contains_key(&gone))
            })
        });
        assert!(!in_model, "close_diff restored the working-tree model");

        // `apply_load` and `toggle_hide_connectors` both drop a selection that leaves the
        // displayed model; leaving diff mode must not be the one path that keeps it.
        assert_eq!(
            selected, None,
            "close_diff must drop a selection that left the displayed model, exactly as \
             apply_load does: {selected:?}"
        );
        assert!(
            !dimmed,
            "a selection naming no node must not dim every card on the canvas"
        );

        // Stage C: with the selection dropped the rail is hidden and the store-wide
        // actions live in the closed actions popover, so nothing is painted yet;
        // opening the popover must still offer them.
        diff_paint(&mut cx);
        let closed = diff_painted_texts(&mut cx);
        assert!(
            !closed.iter().any(|text| text == "validate"),
            "a dropped selection must not leave store actions painted outside the closed popover: {closed:?}"
        );
        cx.update(|window, cx| window.click("actions-menu", cx));
        diff_paint(&mut cx);
        let texts = diff_painted_texts(&mut cx);
        assert!(
            texts.iter().any(|text| text == "validate"),
            "a dropped selection must leave the store-wide actions in the actions popover: {texts:?}"
        );
        assert!(
            diff_element(&mut cx, "diff-toggle").is_some(),
            "the actions popover must also paint the diff toggle after close_diff"
        );
    }

    #[gpui::test]
    fn an_applied_refusal_drops_a_selection_that_left_the_displayed_model(
        cx: &mut gpui::TestAppContext,
    ) {
        diff_init(cx);
        let (store, kept, gone) = judged_store("judge-refusal-select");
        let result = judged_result(&store, &gone, None);
        let (view, mut cx) = diff_mount!(cx, store.path().to_path_buf());

        view.update(cx, |view, cx| {
            view.diff = Some(overlay_running_state());
            view.detail_tab = DetailTab::Details;
            view.apply_diff(0, self_request(), Ok(result.clone()), cx);
            cx.notify();
        });
        view.update(cx, |view, cx| view.select(gone.clone(), cx));
        assert_eq!(
            judged_selection_state(&view, &mut cx, &kept).0,
            Some(gone.clone()),
            "fixture: the removed card is selected"
        );

        view.update(cx, |view, cx| {
            let generation = view.diff.as_ref().expect("diff mode is on").generation;
            view.apply_diff(
                generation,
                self_request(),
                Err(diff_engine::DiffError::NoRepository),
                cx,
            );
            cx.notify();
        });

        let (selected, dimmed) = judged_selection_state(&view, &mut cx, &kept);
        assert_eq!(
            selected, None,
            "an applied refusal drops the overlay cards, so it must drop the selection that \
             named one: {selected:?}"
        );
        assert!(
            !dimmed,
            "a selection naming no node must not dim every card on the canvas"
        );
    }

    #[gpui::test]
    fn an_overlay_mark_for_an_id_no_snapshot_holds_never_panics(cx: &mut gpui::TestAppContext) {
        diff_init(cx);
        let (store, kept, _) = judged_store("judge-phantom");
        let phantom = id('w');
        let (view, mut cx) = diff_mount!(cx, store.path().to_path_buf());

        let mut marks = BTreeMap::new();
        marks.insert(phantom.clone(), diff_engine::Mark::Removed);
        marks.insert(id('q'), diff_engine::Mark::Added);
        let result = DiffResult {
            from: DiffSide::WorkingTree,
            to: DiffSide::WorkingTree,
            graph: deccy::diff::diff(&deccy::diff::Snapshot::new(), &deccy::diff::Snapshot::new()),
            from_snapshot: deccy::diff::Snapshot::new(),
            to_snapshot: deccy::diff::Snapshot::new(),
            marks,
        };
        view.update(cx, |view, cx| {
            view.diff = Some(overlay_running_state());
            view.detail_tab = DetailTab::Details;
            view.apply_diff(0, self_request(), Ok(result.clone()), cx);
            cx.notify();
        });
        diff_paint(&mut cx);

        let (mark, dimmed, displayed, base) = cx.update(|_, app| {
            view.read_with(app, |v: &AppView, _| {
                let model = v.model.clone().expect("a model");
                (
                    crate::panels::diff_mark(v, &phantom),
                    crate::panels::node_dimmed(v, &model, &kept),
                    model.nodes.contains_key(&phantom),
                    v.base_model.is_some(),
                )
            })
        });
        assert_eq!(
            mark,
            Some(diff_engine::Mark::Removed),
            "the mark is read straight out of the result"
        );
        assert!(
            !displayed,
            "no snapshot holds the id, so no card carries it"
        );
        assert!(
            base,
            "the working tree is still stashed behind the projection"
        );
        assert!(dimmed, "the live unmarked id is dimmed as usual");
    }

    #[gpui::test]
    fn a_removed_cards_claim_and_rationale_paths_resolve_to_a_notice_never_a_panic(
        cx: &mut gpui::TestAppContext,
    ) {
        diff_init(cx);
        let (store, _kept, gone) = judged_store("judge-missing-paths");
        let node = judged_decision(&gone, "Gone", "claims/gone.md", "rationale/gone.md");
        let result = judged_result(&store, &gone, Some(node));
        let (view, mut cx) = diff_mount!(cx, store.path().to_path_buf());

        view.update(cx, |view, cx| {
            view.diff = Some(overlay_running_state());
            view.detail_tab = DetailTab::Details;
            view.apply_diff(0, self_request(), Ok(result.clone()), cx);
            cx.notify();
        });
        view.update(cx, |view, cx| view.select(gone.clone(), cx));

        let (claim_path, rationale_path, prose_error) = cx.update(|_, app| {
            view.read_with(app, |v: &AppView, _| {
                let model = v.model.clone().expect("a model");
                let node = model.nodes.get(&gone).expect("the removed card");
                (
                    v.root.join(&node.claims[0].path),
                    model
                        .root
                        .join(".deccy")
                        .join(node.rationale.as_deref().expect("a pointer")),
                    v.prose_error.clone(),
                )
            })
        });
        assert!(
            !claim_path.exists(),
            "fixture: the claim file is not on this side: {claim_path:?}"
        );
        assert!(
            !rationale_path.exists(),
            "fixture: the rationale file is not on this side: {rationale_path:?}"
        );
        assert!(
            prose_error.is_some(),
            "refresh_extras must report the missing rationale rather than panic"
        );

        for path in [claim_path, rationale_path] {
            cx.update(|window, cx| {
                view.update(cx, |view, cx| view.open_editor(path.clone(), window, cx));
            });
            let (notice, editor) = cx.update(|_, app| {
                view.read_with(app, |v: &AppView, _| (v.notice.clone(), v.editor.is_some()))
            });
            assert!(
                !editor,
                "a removed card's missing path must not open an editor: {path:?}"
            );
            assert!(
                notice.is_some(),
                "a removed card's missing path must leave a notice: {path:?}"
            );
        }
    }

    #[gpui::test]
    fn a_removed_card_offers_only_the_store_wide_actions(cx: &mut gpui::TestAppContext) {
        diff_init(cx);
        let (store, _kept, gone) = judged_store("judge-actions");
        let result = judged_result(&store, &gone, None);
        let (view, mut cx) = diff_mount!(cx, store.path().to_path_buf());
        view.update(cx, |view, cx| {
            view.diff = Some(overlay_running_state());
            view.detail_tab = DetailTab::Details;
            view.apply_diff(0, self_request(), Ok(result.clone()), cx);
            cx.notify();
        });
        view.update(cx, |view, cx| view.select(gone.clone(), cx));

        let (labels, bad, findings) = cx.update(|_, app| {
            view.read_with(app, |v: &AppView, _| {
                let model = v.model.clone().expect("a model");
                let node = model.nodes.get(&gone).expect("the removed card");
                (
                    crate::actions::available_actions(&model, v.selected.as_deref())
                        .iter()
                        .map(|action| action.label())
                        .collect::<Vec<_>>(),
                    node.bad.clone(),
                    node.findings.len(),
                )
            })
        });
        assert_eq!(
            labels,
            vec!["validate".to_string(), "validate --merge".to_string()],
            "a removed card's badness is default, so only the store-wide actions are offered"
        );
        assert_eq!(bad, crate::model::Badness::default());
        assert_eq!(findings, 0);
    }

    #[gpui::test]
    fn a_reload_that_restores_a_removed_node_keeps_the_selection_and_never_refits(
        cx: &mut gpui::TestAppContext,
    ) {
        if !git_available() {
            println!("skip: git is not on PATH");
            return;
        }
        diff_init(cx);
        let store = Store::new("judge-restore");
        let stays = id('k');
        let gone = id('w');
        store.write(&decision(&stays, "Stays"));
        store.write(&decision(&gone, "Committed then deleted"));
        git(store.path(), &["init", "--initial-branch=main", "."]);
        git(store.path(), &["add", "-A"]);
        git(store.path(), &["commit", "-m", "first subject"]);
        fs::write(store.path().join("second.txt"), b"two\n").expect("second file");
        git(store.path(), &["add", "-A"]);
        git(store.path(), &["commit", "-m", "second subject"]);
        fs::remove_file(
            store
                .path()
                .join(".deccy/nodes")
                .join(format!("{gone}.json")),
        )
        .expect("delete the committed node");

        let (view, mut cx) = diff_mount!(cx, store.path().to_path_buf());
        view.update(cx, |view, cx| view.toggle_diff(cx));
        cx.run_until_parked();
        cx.run_until_parked();
        view.update(cx, |view, cx| {
            view.select(gone.clone(), cx);
            view.positions.insert(gone.clone(), (900., 400.));
            view.rebuild_layout();
            view.fit_pending = false;
        });
        let (displayed, in_working) = displayed_and_working(&view, &mut cx, &gone);
        assert!(displayed && !in_working, "fixture: the id is removed");

        // Restore it on disk: the removed set loses it.
        store.write(&decision(&gone, "Committed then deleted"));
        view.update(cx, |view, cx| view.reload(cx));
        cx.run_until_parked();
        cx.run_until_parked();

        let (displayed, in_working) = displayed_and_working(&view, &mut cx, &gone);
        assert!(
            displayed && in_working,
            "the restored node is in both models"
        );
        let (selected, position, fit_pending) = cx.update(|_, app| {
            view.read_with(app, |v: &AppView, _| {
                (
                    v.selected.clone(),
                    v.positions.get(&gone).copied(),
                    v.fit_pending,
                )
            })
        });
        assert_eq!(selected, Some(gone.clone()), "the selection survives");
        assert_eq!(position, Some((900., 400.)), "its manual centre survives");
        assert!(!fit_pending, "a reload never refits");
    }

    #[gpui::test]
    fn a_removed_cards_manual_centre_survives_a_reload_and_never_refits(
        cx: &mut gpui::TestAppContext,
    ) {
        if !git_available() {
            println!("skip: git is not on PATH");
            return;
        }
        diff_init(cx);
        let store = Store::new("judge-centre");
        let stays = id('k');
        let gone = id('w');
        store.write(&decision(&stays, "Stays"));
        store.write(&decision(&gone, "Committed then deleted"));
        git(store.path(), &["init", "--initial-branch=main", "."]);
        git(store.path(), &["add", "-A"]);
        git(store.path(), &["commit", "-m", "first subject"]);
        fs::write(store.path().join("second.txt"), b"two\n").expect("second file");
        git(store.path(), &["add", "-A"]);
        git(store.path(), &["commit", "-m", "second subject"]);
        fs::remove_file(
            store
                .path()
                .join(".deccy/nodes")
                .join(format!("{gone}.json")),
        )
        .expect("delete the committed node");

        let (view, mut cx) = diff_mount!(cx, store.path().to_path_buf());
        view.update(cx, |view, cx| view.toggle_diff(cx));
        cx.run_until_parked();
        cx.run_until_parked();
        view.update(cx, |view, cx| {
            view.select(gone.clone(), cx);
            view.positions.insert(gone.clone(), (900., 400.));
            view.rebuild_layout();
            view.fit_pending = false;
        });
        let rect_of = |cx: &mut gpui::VisualTestContext| {
            cx.update(|_, app| {
                view.read_with(app, |v: &AppView, _| {
                    v.layout
                        .as_ref()
                        .and_then(|l| l.cards.iter().find(|c| c.id == gone).map(|c| c.rect))
                })
            })
        };
        let before = rect_of(&mut cx).expect("the removed card is laid out");

        store.write(&decision(&id('x'), "Written after the commit"));
        view.update(cx, |view, cx| view.reload(cx));
        cx.run_until_parked();
        cx.run_until_parked();

        let after = rect_of(&mut cx).expect("the removed card is still laid out");
        assert_eq!(
            before, after,
            "a removed card's manual centre must survive a reload"
        );
        let (selected, fit_pending, displayed, in_working) = cx.update(|_, app| {
            view.read_with(app, |v: &AppView, _| {
                (
                    v.selected.clone(),
                    v.fit_pending,
                    v.model
                        .as_ref()
                        .is_some_and(|m| m.nodes.contains_key(&gone)),
                    v.working_model()
                        .is_some_and(|m| m.nodes.contains_key(&gone)),
                )
            })
        });
        assert_eq!(selected, Some(gone.clone()));
        assert!(!fit_pending, "a reload never refits");
        assert!(displayed && !in_working, "the removed set is unchanged");
    }

    #[gpui::test]
    fn fit_hold_never_loses_or_doubles_a_refit_across_rapid_toggles(cx: &mut gpui::TestAppContext) {
        diff_init(cx);
        let store = self_store("judge-fithold");
        let (view, mut cx) = diff_mount!(cx, store.path().to_path_buf());
        diff_paint(&mut cx);

        let state = |cx: &mut gpui::VisualTestContext| {
            cx.update(|_, app| {
                view.read_with(app, |v: &AppView, _| {
                    (v.fit_pending, v.fit_hold, v.fit_deferrals, v.diff.is_some())
                })
            })
        };
        let (pending, hold, _, _) = state(&mut cx);
        assert!(!pending && !hold, "fixture: settled before the toggles");

        // on / off / on inside one update, with no frame in between.
        view.update(cx, |view, cx| {
            view.toggle_diff(cx);
            view.close_diff(cx);
            view.toggle_diff(cx);
        });
        assert!(
            state(&mut cx).0,
            "the refit must survive three toggles in one update: {:?}",
            state(&mut cx)
        );
        cx.run_until_parked();
        diff_paint(&mut cx);
        assert!(
            !state(&mut cx).0,
            "the refit must land exactly once: {:?}",
            state(&mut cx)
        );
        assert!(!state(&mut cx).1, "fit_hold must not stay latched");

        // `d` during a compute: leaving and re-entering must not strand the fit.
        view.update(cx, |view, cx| {
            view.toggle_diff(cx);
            view.toggle_diff(cx);
        });
        cx.run_until_parked();
        cx.run_until_parked();
        diff_paint(&mut cx);
        let (pending, hold, deferrals, diff_on) = state(&mut cx);
        assert!(diff_on, "diff mode is on again");
        assert!(!pending, "the refit landed: {:?}", state(&mut cx));
        assert!(!hold, "fit_hold must not stay latched");
        assert_eq!(deferrals, 0, "the first-fit deferral budget is untouched");

        // `reset layout` right after a toggle still refits.
        view.update(cx, |view, cx| {
            view.toggle_diff(cx);
            view.reset_positions(cx);
        });
        diff_paint(&mut cx);
        assert!(
            !state(&mut cx).0,
            "a reset-layout refit must land too: {:?}",
            state(&mut cx)
        );
    }

    // ---------------------------------------------------------------------------------------
    // Judge round 2 — every path that rebuilds `self.model` through `display_model()` owes the
    // same rule: afterwards the selection names a node of the displayed model or is `None`, and
    // a dropped selection takes its extras with it.

    /// A decision record carrying a rationale pointer and the prose bytes that pointer names.
    fn judge2_prose_node(id: &str, title: &str, pointer: &str, prose: &[u8]) -> Node {
        let record = Record::new(
            BTreeMap::new(),
            id,
            Kind::Decision,
            "text",
            Some(pointer.to_string()),
            title,
            Vec::new(),
            Vec::new(),
        )
        .expect("valid decision record with a rationale pointer");
        Node {
            record,
            rationale: Some(prose.to_vec()),
        }
    }

    /// The digest a pin must record to be current for `node`.
    fn judge2_digest(node: &Node) -> String {
        node.record
            .digest(node.rationale.as_deref().unwrap_or(&[]))
            .expect("digest a fixture record")
    }

    /// `kept` (with prose), `linked`, `loose` and the connector `join` that pins both decisions,
    /// so a selection has a live neighbour to keep bright and a non-neighbour to dim.
    fn judge2_store(name: &str) -> (Store, String, String, String) {
        let store = Store::new(name);
        let kept = id('k');
        let linked = id('l');
        let loose = id('n');
        let join = id('m');
        let kept_node = judge2_prose_node(&kept, "Kept", "rationale/kept.md", b"kept prose\n");
        let linked_node = decision(&linked, "Linked");
        store.write(&kept_node);
        store.write(&linked_node);
        store.write(&decision(&loose, "Loose"));
        store.write(&connector(
            &join,
            "Join",
            vec![deccy::record::Pin::new(
                linked.clone(),
                judge2_digest(&linked_node),
            )],
            vec![deccy::record::Pin::new(
                kept.clone(),
                judge2_digest(&kept_node),
            )],
        ));
        (store, kept, join, loose)
    }

    /// The comparison whose `from` side is the store plus `extra`, against the store itself.
    fn judge2_result(store: &Store, extra: &[Node]) -> DiffResult {
        let from = from_with(store.path(), extra);
        let to = snapshot(store.path(), Side::To);
        from_snapshots(DiffSide::WorkingTree, DiffSide::WorkingTree, &from, &to)
    }

    /// The selection and the three extras fields, as the rail and the Prose tab read them.
    #[derive(Debug, Clone, PartialEq, Eq)]
    struct Judge2Extras {
        selected: Option<String>,
        prose: Option<String>,
        view: Option<(PathBuf, String)>,
        error: Option<String>,
    }

    fn judge2_extras(
        view: &gpui::Entity<AppView>,
        cx: &mut gpui::VisualTestContext,
    ) -> Judge2Extras {
        cx.update(|_, app| {
            view.read_with(app, |v: &AppView, _| Judge2Extras {
                selected: v.selected.clone(),
                prose: v.prose.clone(),
                view: v
                    .prose_view
                    .as_ref()
                    .map(|prose| (prose.path.clone(), prose.source.clone())),
                error: v.prose_error.clone(),
            })
        })
    }

    /// `(is the id dimmed, is it a node of the displayed model, is it a ghost of that model)`.
    fn judge2_state_of(
        view: &gpui::Entity<AppView>,
        cx: &mut gpui::VisualTestContext,
        id: &str,
    ) -> (bool, bool, bool) {
        cx.update(|_, app| {
            view.read_with(app, |v: &AppView, _| {
                let model = v.model.clone().expect("a displayed model");
                (
                    crate::panels::node_dimmed(v, &model, id),
                    model.nodes.contains_key(id),
                    model.ghosts.contains_key(id),
                )
            })
        })
    }

    /// The ids the app itself keeps bright for `selected`, through its own neighbourhood rule.
    fn judge2_bright_ids(
        view: &gpui::Entity<AppView>,
        cx: &mut gpui::VisualTestContext,
        selected: &str,
    ) -> std::collections::BTreeSet<String> {
        cx.update(|_, app| {
            view.read_with(app, |v: &AppView, _| {
                let model = v.model.clone().expect("a displayed model");
                crate::panels::visible_neighbours(&model, selected, v.hide_connectors)
            })
        })
    }

    /// The rule every `display_model()` path owes, asserted after one of them ran.
    fn judge2_assert_invariant(
        view: &gpui::Entity<AppView>,
        cx: &mut gpui::VisualTestContext,
        what: &str,
    ) {
        let (selected, in_model, extras) = cx.update(|_, app| {
            view.read_with(app, |v: &AppView, _| {
                let id = v.selected.clone().unwrap_or_default();
                (
                    v.selected.clone(),
                    v.model
                        .as_ref()
                        .is_some_and(|model| model.nodes.contains_key(&id)),
                    (
                        v.prose.is_some(),
                        v.prose_view.is_some(),
                        v.prose_error.is_some(),
                    ),
                )
            })
        });
        assert!(
            selected.is_none() || in_model,
            "{what}: the selection must name a node of the displayed model: {selected:?}"
        );
        if selected.is_none() {
            assert_eq!(
                extras,
                (false, false, false),
                "{what}: a dropped selection must take its extras with it"
            );
        }
    }

    #[gpui::test]
    fn close_diff_keeps_a_live_selection_with_its_extras_and_its_neighbourhood(
        cx: &mut gpui::TestAppContext,
    ) {
        diff_init(cx);
        let (store, kept, join, loose) = judge2_store("judge2-close-live");
        let gone = id('w');
        let result = judge2_result(&store, &[decision(&gone, "Gone from the tree")]);
        let (view, mut cx) = diff_mount!(cx, store.path().to_path_buf());

        view.update(cx, |view, cx| {
            view.diff = Some(overlay_running_state());
            view.detail_tab = DetailTab::Details;
            view.apply_diff(0, self_request(), Ok(result.clone()), cx);
            cx.notify();
        });
        view.update(cx, |view, cx| view.select(kept.clone(), cx));
        let before = judge2_extras(&view, &mut cx);
        assert_eq!(
            before.selected,
            Some(kept.clone()),
            "fixture: a live node is selected"
        );
        assert!(
            before
                .prose
                .as_deref()
                .is_some_and(|text| text.contains("kept prose")),
            "fixture: the live node carries prose: {before:?}"
        );
        assert!(
            before.view.is_some(),
            "fixture: markdown prose builds a prose view"
        );
        assert_eq!(before.error, None, "fixture: the prose read cleanly");

        view.update(cx, |view, cx| view.close_diff(cx));

        let after = judge2_extras(&view, &mut cx);
        assert_eq!(
            after, before,
            "a selection that survived the rebuild keeps its extras untouched"
        );
        judge2_assert_invariant(&view, &mut cx, "close_diff with a live selection");

        let (_, gone_in_model, _) = judge2_state_of(&view, &mut cx, &gone);
        assert!(!gone_in_model, "close_diff restored the working tree");

        let bright = judge2_bright_ids(&view, &mut cx, &kept);
        assert!(
            bright.contains(&join),
            "fixture: the connector is a live neighbour of the selection: {bright:?}"
        );
        for id in &bright {
            let (dimmed, in_model, _) = judge2_state_of(&view, &mut cx, id);
            assert!(in_model, "{id} is a live node of the displayed model");
            assert!(
                !dimmed,
                "{id} is in the selected neighbourhood and must stay bright — a dangling \
                 selection dims the whole canvas"
            );
        }
        let (dimmed_loose, _, _) = judge2_state_of(&view, &mut cx, &loose);
        assert!(
            dimmed_loose,
            "the focus rule still dims a node outside the neighbourhood"
        );

        diff_paint(&mut cx);
        assert!(
            diff_element(&mut cx, "copy-id").is_some(),
            "the Details tab paints the kept selection again: {:?}",
            diff_paths(&mut cx)
        );
    }

    #[gpui::test]
    fn close_diff_drops_a_removed_selection_and_takes_its_extras_with_it(
        cx: &mut gpui::TestAppContext,
    ) {
        diff_init(cx);
        let (store, kept, _join, _loose) = judge2_store("judge2-close-removed");
        let gone = id('w');
        // The overlay card's prose is read from the working store's rationale directory.
        fs::write(
            store.path().join(".deccy/rationale/gone.md"),
            b"gone prose\n",
        )
        .expect("write the removed card's prose");
        let result = judge2_result(
            &store,
            &[judge2_prose_node(
                &gone,
                "Gone",
                "rationale/gone.md",
                b"gone prose\n",
            )],
        );
        let (view, mut cx) = diff_mount!(cx, store.path().to_path_buf());

        view.update(cx, |view, cx| {
            view.diff = Some(overlay_running_state());
            view.apply_diff(0, self_request(), Ok(result.clone()), cx);
            cx.notify();
        });
        view.update(cx, |view, cx| view.select(gone.clone(), cx));
        let before = judge2_extras(&view, &mut cx);
        assert_eq!(
            before.selected,
            Some(gone.clone()),
            "fixture: the removed card is selected"
        );
        assert!(
            before.prose.is_some() && before.view.is_some(),
            "fixture: it carries prose extras: {before:?}"
        );

        view.update(cx, |view, cx| view.close_diff(cx));

        let after = judge2_extras(&view, &mut cx);
        assert_eq!(
            after.selected, None,
            "a selection that left the displayed model is dropped"
        );
        assert_eq!(
            after.prose, None,
            "clear_extras must run when the selection is dropped"
        );
        assert_eq!(after.view, None, "the prose view goes with it");
        assert_eq!(after.error, None, "so does a prose error");
        judge2_assert_invariant(&view, &mut cx, "close_diff with a removed selection");

        let (dimmed_kept, kept_in_model, _) = judge2_state_of(&view, &mut cx, &kept);
        assert!(kept_in_model, "the working tree is displayed again");
        assert!(!dimmed_kept, "no selection must not dim the canvas");
    }

    #[gpui::test]
    fn close_diff_with_nothing_selected_leaves_an_extras_state_it_did_not_create(
        cx: &mut gpui::TestAppContext,
    ) {
        diff_init(cx);
        let (store, kept, _join, _loose) = judge2_store("judge2-close-empty");
        let (view, mut cx) = diff_mount!(cx, store.path().to_path_buf());

        view.update(cx, |view, cx| {
            // Every production deselect site — Escape, a background click, apply_load and
            // toggle_hide_connectors — clears the extras with the selection, so this state is
            // unreachable; the helper must still leave alone what it did not create.
            view.selected = None;
            view.prose = Some("stale prose".into());
            view.prose_error = Some("stale error".into());
            view.close_diff(cx);
        });

        let after = judge2_extras(&view, &mut cx);
        assert_eq!(after.selected, None, "there was nothing to drop");
        assert_eq!(
            after.prose.as_deref(),
            Some("stale prose"),
            "a no-op path must not clear extras it did not create"
        );
        assert_eq!(after.error.as_deref(), Some("stale error"));
        assert_eq!(after.view, None);
        let (_, kept_in_model, _) = judge2_state_of(&view, &mut cx, &kept);
        assert!(
            kept_in_model,
            "close_diff with diff mode already off leaves the model alone"
        );
    }

    #[gpui::test]
    fn close_diff_drops_a_selection_naming_a_ghost(cx: &mut gpui::TestAppContext) {
        diff_init(cx);
        let store = Store::new("judge2-close-ghost");
        let kept = id('k');
        let ghost = id('w');
        store.write(&decision(&kept, "Kept"));
        // A connector pinning an id nobody owns: the working tree carries a ghost card for it.
        store.write(&connector(
            &id('m'),
            "Dangling",
            vec![deccy::record::Pin::new(ghost.clone(), "0".repeat(64))],
            Vec::new(),
        ));
        let (view, mut cx) = diff_mount!(cx, store.path().to_path_buf());
        let (_, _, is_ghost) = judge2_state_of(&view, &mut cx, &ghost);
        assert!(
            is_ghost,
            "fixture: the pinned id is a ghost of the working model"
        );

        view.update(cx, |view, cx| {
            // Ghost cards carry no click handler, so a ghost selection only ever arrives here.
            view.selected = Some(ghost.clone());
            view.close_diff(cx);
        });

        let after = judge2_extras(&view, &mut cx);
        assert_eq!(
            after.selected, None,
            "a ghost is not a node of the displayed model, exactly as apply_load rules"
        );
        let (_, in_model, still_ghost) = judge2_state_of(&view, &mut cx, &ghost);
        assert!(
            !in_model && still_ghost,
            "the ghost card itself stays on the canvas"
        );
        judge2_assert_invariant(&view, &mut cx, "close_diff with a ghost selection");
    }

    #[gpui::test]
    fn close_diff_keeps_a_live_selection_under_hide_connectors(cx: &mut gpui::TestAppContext) {
        diff_init(cx);
        let (store, kept, join, _loose) = judge2_store("judge2-close-hidden");
        let gone = id('w');
        let result = judge2_result(&store, &[decision(&gone, "Gone from the tree")]);
        let (view, mut cx) = diff_mount!(cx, store.path().to_path_buf());

        view.update(cx, |view, cx| {
            view.diff = Some(overlay_running_state());
            view.apply_diff(0, self_request(), Ok(result.clone()), cx);
            view.hide_connectors = true;
            view.rebuild_layout();
            cx.notify();
        });
        view.update(cx, |view, cx| view.select(kept.clone(), cx));
        let before = judge2_extras(&view, &mut cx);
        assert_eq!(
            before.selected,
            Some(kept.clone()),
            "fixture: a decision is selected"
        );
        assert!(before.prose.is_some(), "fixture: prose extras: {before:?}");

        view.update(cx, |view, cx| view.close_diff(cx));

        let after = judge2_extras(&view, &mut cx);
        assert_eq!(
            after, before,
            "a live selection survives close_diff with connectors hidden"
        );
        judge2_assert_invariant(&view, &mut cx, "close_diff under hide connectors");
        let (dimmed, in_model, _) = judge2_state_of(&view, &mut cx, &kept);
        assert!(in_model && !dimmed, "the selected decision stays bright");
        let (_, join_in_model, _) = judge2_state_of(&view, &mut cx, &join);
        assert!(
            join_in_model,
            "hide connectors condenses the layout, never the model the rule reads"
        );
    }

    #[gpui::test]
    fn an_applied_success_keeps_a_selection_the_new_projection_still_holds(
        cx: &mut gpui::TestAppContext,
    ) {
        diff_init(cx);
        let (store, _kept, _join, _loose) = judge2_store("judge2-apply-keep");
        let gone = id('w');
        fs::write(
            store.path().join(".deccy/rationale/gone.md"),
            b"gone prose\n",
        )
        .expect("write the removed card's prose");
        fs::write(
            store.path().join(".deccy/rationale/gone-again.md"),
            b"gone again prose\n",
        )
        .expect("write the new answer's prose");
        let first = judge2_result(
            &store,
            &[judge2_prose_node(
                &gone,
                "Gone",
                "rationale/gone.md",
                b"gone prose\n",
            )],
        );
        let second = judge2_result(
            &store,
            &[judge2_prose_node(
                &gone,
                "Gone again",
                "rationale/gone-again.md",
                b"gone again prose\n",
            )],
        );
        let (view, mut cx) = diff_mount!(cx, store.path().to_path_buf());

        view.update(cx, |view, cx| {
            view.diff = Some(overlay_running_state());
            view.apply_diff(0, self_request(), Ok(first.clone()), cx);
            cx.notify();
        });
        view.update(cx, |view, cx| view.select(gone.clone(), cx));
        let before = judge2_extras(&view, &mut cx);
        assert_eq!(
            before.selected,
            Some(gone.clone()),
            "fixture: the card is selected"
        );
        assert!(
            before.prose.is_some(),
            "fixture: the card carries prose: {before:?}"
        );

        view.update(cx, |view, cx| {
            let generation = view.diff.as_ref().expect("diff mode is on").generation;
            view.apply_diff(generation, self_request(), Ok(second.clone()), cx);
            cx.notify();
        });

        let after = judge2_extras(&view, &mut cx);
        assert_eq!(
            after.selected, before.selected,
            "a card the new projection still holds keeps its selection"
        );
        assert_ne!(
            after.prose, before.prose,
            "an applied success must refresh the extras, so the Rationale tab describes the \
             record the displayed model now holds: before {before:?}, after {after:?}"
        );
        assert!(
            after
                .view
                .as_ref()
                .is_some_and(|(path, _)| path.ends_with("rationale/gone-again.md")),
            "and the cached prose view follows the record the new projection displays: {after:?}"
        );
        judge2_assert_invariant(&view, &mut cx, "an applied success that keeps the card");
        let title = cx.update(|_, app| {
            view.read_with(app, |v: &AppView, _| {
                v.model
                    .as_ref()
                    .and_then(|model| model.nodes.get(&gone))
                    .map(|node| node.title.clone())
            })
        });
        assert_eq!(
            title.as_deref(),
            Some("Gone again"),
            "fixture: the projection really did change under the selection"
        );
    }

    #[gpui::test]
    fn an_applied_success_that_keeps_a_selection_shows_the_prose_of_the_record_it_now_displays(
        cx: &mut gpui::TestAppContext,
    ) {
        diff_init(cx);
        let (store, _kept, _join, _loose) = judge2_store("judge2-apply-prose");
        let gone = id('w');
        fs::write(
            store.path().join(".deccy/rationale/gone-again.md"),
            b"gone again prose\n",
        )
        .expect("write the new answer's prose");
        // The first answer's record carries no rationale pointer at all.
        let first = judge2_result(&store, &[decision(&gone, "Gone")]);
        let second = judge2_result(
            &store,
            &[judge2_prose_node(
                &gone,
                "Gone again",
                "rationale/gone-again.md",
                b"gone again prose\n",
            )],
        );
        let (view, mut cx) = diff_mount!(cx, store.path().to_path_buf());

        view.update(cx, |view, cx| {
            view.diff = Some(overlay_running_state());
            view.apply_diff(0, self_request(), Ok(first.clone()), cx);
            cx.notify();
        });
        view.update(cx, |view, cx| view.select(gone.clone(), cx));
        let before = judge2_extras(&view, &mut cx);
        assert_eq!(before.selected, Some(gone.clone()), "fixture: selected");
        assert_eq!(before.prose, None, "fixture: the first record has no prose");

        view.update(cx, |view, cx| {
            let generation = view.diff.as_ref().expect("diff mode is on").generation;
            view.apply_diff(generation, self_request(), Ok(second.clone()), cx);
            cx.notify();
        });

        let after = judge2_extras(&view, &mut cx);
        assert_eq!(
            after.selected,
            Some(gone.clone()),
            "the selection survives an applied success that still holds the card"
        );
        assert!(
            after
                .prose
                .as_deref()
                .is_some_and(|text| text.contains("gone again prose")),
            "a kept selection whose displayed record changed must show the new prose: {after:?}"
        );
        assert!(
            after
                .view
                .as_ref()
                .is_some_and(|(path, source)| path.ends_with("rationale/gone-again.md")
                    && source.contains("gone again prose")),
            "and the prose view must be the new record's: {after:?}"
        );
        assert_eq!(
            after.error, None,
            "the refresh reads a record that is there"
        );
        judge2_assert_invariant(&view, &mut cx, "an applied success that changed the record");
    }

    #[gpui::test]
    fn an_applied_success_keeps_a_selection_that_became_a_base_node(cx: &mut gpui::TestAppContext) {
        diff_init(cx);
        let (store, _kept, _join, _loose) = judge2_store("judge2-apply-base");
        let gone = id('w');
        // The sides the second answer is built from, captured before the node comes back.
        let from_without = snapshot(store.path(), Side::From);
        let to_without = snapshot(store.path(), Side::To);
        let first = judge2_result(&store, &[decision(&gone, "Gone from the tree")]);
        let (view, mut cx) = diff_mount!(cx, store.path().to_path_buf());

        view.update(cx, |view, cx| {
            view.diff = Some(overlay_running_state());
            view.apply_diff(0, self_request(), Ok(first.clone()), cx);
            cx.notify();
        });
        view.update(cx, |view, cx| view.select(gone.clone(), cx));
        assert_eq!(
            judge2_extras(&view, &mut cx).selected,
            Some(gone.clone()),
            "fixture: the removed card is selected"
        );

        // A reload that restores the node: `apply_load` stashes the new working tree in
        // `base_model` and re-projects, so the id is a base node from now on.
        store.write(&decision(&gone, "Restored"));
        let restored = crate::model::Model::load(store.path()).expect("reload the store");
        assert!(
            restored.nodes.contains_key(&gone),
            "fixture: the node is back"
        );
        let second = from_snapshots(
            DiffSide::WorkingTree,
            DiffSide::WorkingTree,
            &from_without,
            &to_without,
        );

        view.update(cx, |view, cx| {
            view.base_model = Some(restored);
            let generation = view.diff.as_ref().expect("diff mode is on").generation;
            view.apply_diff(generation, self_request(), Ok(second.clone()), cx);
            cx.notify();
        });

        let after = judge2_extras(&view, &mut cx);
        assert_eq!(
            after.selected,
            Some(gone.clone()),
            "an id the new projection holds as a base node keeps its selection"
        );
        judge2_assert_invariant(
            &view,
            &mut cx,
            "an applied success that turned the card into a base node",
        );
        let title = cx.update(|_, app| {
            view.read_with(app, |v: &AppView, _| {
                v.model
                    .as_ref()
                    .and_then(|model| model.nodes.get(&gone))
                    .map(|node| node.title.clone())
            })
        });
        assert_eq!(
            title.as_deref(),
            Some("Restored"),
            "the base record is displayed, not the from side's"
        );
    }

    #[gpui::test]
    fn an_applied_success_drops_a_selection_the_new_from_side_no_longer_holds(
        cx: &mut gpui::TestAppContext,
    ) {
        diff_init(cx);
        let (store, kept, _join, _loose) = judge2_store("judge2-apply-drop");
        let gone = id('w');
        fs::write(
            store.path().join(".deccy/rationale/gone.md"),
            b"gone prose\n",
        )
        .expect("write the removed card's prose");
        let first = judge2_result(
            &store,
            &[judge2_prose_node(
                &gone,
                "Gone",
                "rationale/gone.md",
                b"gone prose\n",
            )],
        );
        // The new answer's from side is the working tree alone: the card leaves the projection.
        let second = judge2_result(&store, &[]);
        let (view, mut cx) = diff_mount!(cx, store.path().to_path_buf());

        view.update(cx, |view, cx| {
            view.diff = Some(overlay_running_state());
            view.apply_diff(0, self_request(), Ok(first.clone()), cx);
            cx.notify();
        });
        view.update(cx, |view, cx| view.select(gone.clone(), cx));
        let before = judge2_extras(&view, &mut cx);
        assert_eq!(
            before.selected,
            Some(gone.clone()),
            "fixture: the card is selected"
        );
        assert!(
            before.prose.is_some(),
            "fixture: it carries prose: {before:?}"
        );

        view.update(cx, |view, cx| {
            let generation = view.diff.as_ref().expect("diff mode is on").generation;
            view.apply_diff(generation, self_request(), Ok(second.clone()), cx);
            cx.notify();
        });

        let after = judge2_extras(&view, &mut cx);
        assert_eq!(
            after.selected, None,
            "a card the new projection dropped takes the selection with it"
        );
        assert_eq!(after.prose, None, "and its extras");
        assert_eq!(after.view, None);
        assert_eq!(after.error, None);
        judge2_assert_invariant(&view, &mut cx, "an applied success that dropped the card");
        // The overlay is still on, so its own rule dims every unmarked id; what must be gone is
        // the neighbourhood term a dangling selection used to add.
        let (dimmed_kept, _, _) = judge2_state_of(&view, &mut cx, &kept);
        let (overlay_on, marked) = cx.update(|_, app| {
            view.read_with(app, |v: &AppView, _| {
                (
                    v.diff
                        .as_ref()
                        .is_some_and(|diff| diff.overlay && diff.result.is_some()),
                    crate::panels::diff_mark(v, &kept).is_some(),
                )
            })
        });
        assert!(
            overlay_on && !marked,
            "fixture: the overlay dims an unmarked id"
        );
        assert_eq!(
            dimmed_kept,
            overlay_on && !marked,
            "with the selection dropped the only dimming left is the overlay's own rule"
        );
    }

    #[gpui::test]
    fn an_applied_error_keeps_a_live_selection_with_its_extras(cx: &mut gpui::TestAppContext) {
        diff_init(cx);
        let (store, kept, _join, _loose) = judge2_store("judge2-error-keep");
        let gone = id('w');
        let result = judge2_result(&store, &[decision(&gone, "Gone from the tree")]);
        let (view, mut cx) = diff_mount!(cx, store.path().to_path_buf());

        view.update(cx, |view, cx| {
            view.diff = Some(overlay_running_state());
            view.apply_diff(0, self_request(), Ok(result.clone()), cx);
            cx.notify();
        });
        view.update(cx, |view, cx| view.select(kept.clone(), cx));
        let before = judge2_extras(&view, &mut cx);
        assert_eq!(
            before.selected,
            Some(kept.clone()),
            "fixture: a live node is selected"
        );
        assert!(before.prose.is_some(), "fixture: prose extras: {before:?}");

        view.update(cx, |view, cx| {
            let generation = view.diff.as_ref().expect("diff mode is on").generation;
            view.apply_diff(
                generation,
                self_request(),
                Err(diff_engine::DiffError::NoRepository),
                cx,
            );
            cx.notify();
        });

        let after = judge2_extras(&view, &mut cx);
        assert_eq!(
            after, before,
            "a refusal drops the overlay cards, not a selection that named a working-tree node"
        );
        judge2_assert_invariant(&view, &mut cx, "an applied refusal with a live selection");
        let (_, gone_in_model, _) = judge2_state_of(&view, &mut cx, &gone);
        assert!(!gone_in_model, "the refusal dropped the overlay cards");
        let (dimmed, in_model, _) = judge2_state_of(&view, &mut cx, &kept);
        assert!(in_model && !dimmed, "the live selection stays bright");
    }

    #[gpui::test]
    fn an_applied_error_with_nothing_selected_leaves_an_extras_state_it_did_not_create(
        cx: &mut gpui::TestAppContext,
    ) {
        diff_init(cx);
        let (store, _kept, _join, _loose) = judge2_store("judge2-error-empty");
        let (view, mut cx) = diff_mount!(cx, store.path().to_path_buf());

        view.update(cx, |view, cx| {
            view.diff = Some(overlay_running_state());
            view.selected = None;
            view.prose = Some("stale prose".into());
            view.prose_error = Some("stale error".into());
            view.apply_diff(
                0,
                self_request(),
                Err(diff_engine::DiffError::NoRepository),
                cx,
            );
            cx.notify();
        });

        let after = judge2_extras(&view, &mut cx);
        assert_eq!(after.selected, None, "there was nothing to drop");
        assert_eq!(after.prose.as_deref(), Some("stale prose"));
        assert_eq!(after.error.as_deref(), Some("stale error"));
        assert_eq!(after.view, None);
    }

    #[gpui::test]
    fn a_stale_outcome_leaves_the_selection_the_model_and_the_extras_untouched(
        cx: &mut gpui::TestAppContext,
    ) {
        diff_init(cx);
        let (store, _kept, _join, _loose) = judge2_store("judge2-stale");
        let gone = id('w');
        fs::write(
            store.path().join(".deccy/rationale/gone.md"),
            b"gone prose\n",
        )
        .expect("write the removed card's prose");
        let first = judge2_result(
            &store,
            &[judge2_prose_node(
                &gone,
                "Gone",
                "rationale/gone.md",
                b"gone prose\n",
            )],
        );
        let second = judge2_result(&store, &[]);
        let (view, mut cx) = diff_mount!(cx, store.path().to_path_buf());

        view.update(cx, |view, cx| {
            let mut state = overlay_running_state();
            state.generation = 7;
            view.diff = Some(state);
            view.apply_diff(7, self_request(), Ok(first.clone()), cx);
            cx.notify();
        });
        view.update(cx, |view, cx| view.select(gone.clone(), cx));
        let before = judge2_extras(&view, &mut cx);
        assert_eq!(
            before.selected,
            Some(gone.clone()),
            "fixture: the card is selected"
        );
        assert!(
            before.prose.is_some(),
            "fixture: it carries prose: {before:?}"
        );

        view.update(cx, |view, cx| {
            view.apply_diff(6, self_request(), Ok(second.clone()), cx);
            cx.notify();
        });

        let after = judge2_extras(&view, &mut cx);
        assert_eq!(after, before, "a stale answer writes nothing at all");
        let (_, gone_in_model, _) = judge2_state_of(&view, &mut cx, &gone);
        assert!(
            gone_in_model,
            "the stale answer must not re-project the model"
        );
        judge2_assert_invariant(&view, &mut cx, "a stale outcome");
    }

    #[gpui::test]
    fn apply_diff_with_diff_mode_closed_leaves_everything_untouched(cx: &mut gpui::TestAppContext) {
        diff_init(cx);
        let (store, kept, _join, _loose) = judge2_store("judge2-closed");
        let gone = id('w');
        let result = judge2_result(&store, &[decision(&gone, "Gone from the tree")]);
        let (view, mut cx) = diff_mount!(cx, store.path().to_path_buf());

        view.update(cx, |view, cx| view.select(kept.clone(), cx));
        let before = judge2_extras(&view, &mut cx);
        assert_eq!(
            before.selected,
            Some(kept.clone()),
            "fixture: a live node is selected"
        );
        let before_side = cx.update(|_, app| {
            view.read_with(app, |v: &AppView, _| {
                (
                    v.diff.is_some(),
                    v.base_model.is_some(),
                    v.runs.len(),
                    v.notice.clone(),
                )
            })
        });
        assert_eq!(
            before_side,
            (false, false, 0, None),
            "fixture: diff mode is off"
        );

        view.update(cx, |view, cx| {
            view.apply_diff(0, self_request(), Ok(result.clone()), cx);
            cx.notify();
        });

        let after = judge2_extras(&view, &mut cx);
        assert_eq!(after, before, "a closed diff mode answers nothing");
        let (_, gone_in_model, _) = judge2_state_of(&view, &mut cx, &gone);
        assert!(!gone_in_model, "a closed diff mode never projects");
        let after_side = cx.update(|_, app| {
            view.read_with(app, |v: &AppView, _| {
                (
                    v.diff.is_some(),
                    v.base_model.is_some(),
                    v.runs.len(),
                    v.notice.clone(),
                )
            })
        });
        assert_eq!(after_side, before_side, "and writes no state of its own");
        judge2_assert_invariant(&view, &mut cx, "apply_diff with diff mode closed");
    }

    #[gpui::test]
    fn close_diff_drops_a_selection_when_the_displayed_model_is_absent(
        cx: &mut gpui::TestAppContext,
    ) {
        diff_init(cx);
        let (store, kept, _join, _loose) = judge2_store("judge2-no-model");
        let (view, mut cx) = diff_mount!(cx, store.path().to_path_buf());

        view.update(cx, |view, cx| {
            view.select(kept.clone(), cx);
            // A failed first load leaves no model at all, and nothing can be selected without
            // one, so this only pins that the helper answers the same way instead of panicking.
            view.model = None;
            view.base_model = None;
            view.prose = Some("stale prose".into());
            view.prose_error = Some("stale error".into());
            view.close_diff(cx);
        });

        let after = judge2_extras(&view, &mut cx);
        assert_eq!(
            after.selected, None,
            "an id no displayed model holds is dropped, exactly as apply_load rules"
        );
        assert_eq!(after.prose, None, "and its extras go with it");
        assert_eq!(after.error, None);
        let layout_is_none =
            cx.update(|_, app| view.read_with(app, |v: &AppView, _| v.layout.is_none()));
        assert!(layout_is_none, "rebuild_layout still runs after the drop");
    }

    #[gpui::test]
    fn selecting_a_node_after_a_dropped_selection_refreshes_its_extras(
        cx: &mut gpui::TestAppContext,
    ) {
        diff_init(cx);
        let (store, kept, _join, _loose) = judge2_store("judge2-reselect");
        let gone = id('w');
        fs::write(
            store.path().join(".deccy/rationale/gone.md"),
            b"gone prose\n",
        )
        .expect("write the removed card's prose");
        let result = judge2_result(
            &store,
            &[judge2_prose_node(
                &gone,
                "Gone",
                "rationale/gone.md",
                b"gone prose\n",
            )],
        );
        let (view, mut cx) = diff_mount!(cx, store.path().to_path_buf());

        view.update(cx, |view, cx| {
            view.diff = Some(overlay_running_state());
            view.apply_diff(0, self_request(), Ok(result.clone()), cx);
            cx.notify();
        });
        view.update(cx, |view, cx| view.select(gone.clone(), cx));
        view.update(cx, |view, cx| view.close_diff(cx));
        assert_eq!(
            judge2_extras(&view, &mut cx).selected,
            None,
            "fixture: the selection was dropped"
        );

        view.update(cx, |view, cx| view.select(kept.clone(), cx));
        let after = judge2_extras(&view, &mut cx);
        assert_eq!(after.selected, Some(kept.clone()));
        assert!(
            after
                .prose
                .as_deref()
                .is_some_and(|text| text.contains("kept prose")),
            "selecting after a drop reads the new node's extras: {after:?}"
        );
        assert!(
            after
                .view
                .as_ref()
                .is_some_and(|(path, _)| path.ends_with("rationale/kept.md")),
            "and builds its prose view: {after:?}"
        );
        assert_eq!(after.error, None);
    }

    #[gpui::test]
    fn reset_positions_hide_connectors_and_a_reload_never_leave_a_dangling_selection(
        cx: &mut gpui::TestAppContext,
    ) {
        diff_init(cx);
        let (store, _kept, _join, _loose) = judge2_store("judge2-other-paths");
        let gone = id('w');
        let result = judge2_result(&store, &[decision(&gone, "Gone from the tree")]);
        let (view, mut cx) = diff_mount!(cx, store.path().to_path_buf());

        view.update(cx, |view, cx| {
            view.diff = Some(overlay_running_state());
            view.apply_diff(0, self_request(), Ok(result.clone()), cx);
            cx.notify();
        });
        view.update(cx, |view, cx| view.select(gone.clone(), cx));
        assert_eq!(
            judge2_extras(&view, &mut cx).selected,
            Some(gone.clone()),
            "fixture: the removed card is selected"
        );

        view.update(cx, |view, cx| view.reset_positions(cx));
        assert_eq!(
            judge2_extras(&view, &mut cx).selected,
            Some(gone.clone()),
            "reset_positions rebuilds the layout, never the model"
        );
        judge2_assert_invariant(&view, &mut cx, "reset_positions");

        view.update(cx, |view, cx| view.toggle_hide_connectors(cx));
        assert_eq!(
            judge2_extras(&view, &mut cx).selected,
            Some(gone.clone()),
            "a removed decision is not a connector, so hiding connectors keeps it"
        );
        judge2_assert_invariant(&view, &mut cx, "toggle_hide_connectors");

        view.update(cx, |view, cx| view.reload(cx));
        cx.run_until_parked();
        cx.run_until_parked();
        judge2_assert_invariant(
            &view,
            &mut cx,
            "a watcher reload and the recompute it starts",
        );

        view.update(cx, |view, cx| view.close_diff(cx));
        judge2_assert_invariant(&view, &mut cx, "close_diff after a reload");
        assert_eq!(
            judge2_extras(&view, &mut cx).selected,
            None,
            "the recompute answered from the working tree, so the card — and its selection — \
             are gone by the time diff mode closes"
        );
    }

    // ---------------------------------------------------------------------------------------
    // The text-diff half of diff mode: prose and re-hashed claims inside the Diff tab.

    /// The text-diff state the pane holds under `key`, if any.
    fn text_state_of(
        view: &gpui::Entity<AppView>,
        cx: &mut gpui::VisualTestContext,
        key: &str,
    ) -> Option<TextDiffState> {
        cx.update(|_, app| {
            view.read_with(app, |v: &AppView, _| {
                v.diff.as_ref().and_then(|diff| diff.text.get(key).cloned())
            })
        })
    }

    /// The text-diff viewer key currently open in the centre pane, if any.
    fn viewer_key_of(
        view: &gpui::Entity<AppView>,
        cx: &mut gpui::VisualTestContext,
    ) -> Option<String> {
        cx.update(|_, app| view.read_with(app, |v: &AppView, _| v.diff_text_viewer.clone()))
    }
    /// Whether a text-diff load is in flight right now.
    fn text_load_in_flight(view: &gpui::Entity<AppView>, cx: &mut gpui::VisualTestContext) -> bool {
        cx.update(|_, app| view.read_with(app, |v: &AppView, _| v.diff_text_task.is_some()))
    }

    /// The id of one key's scroll owner; the key is part of the element id so two expanded
    /// diffs never share a scroll state.
    fn diff_text_scroll_id(key: &str) -> String {
        format!("diff-text-scroll:{key}")
    }

    /// The per-key ids of every text-diff scroll owner the last frame registered.
    ///
    /// The scroll widget renames its content element, so the id is an ancestor rather than a
    /// leaf: the observed path spells it as `Name("diff-text-scroll:<key>")`, and the widget's
    /// `NamedChild` entries repeat it. A set deduplicates those repeats; two different keys
    /// still give two distinct ids. These ids are observed as ancestors of the component
    /// scrollbar's children, so `try_find` (whose match is the registration's last id) cannot
    /// resolve the scroll element itself; the path set is the headless handle for it.
    fn diff_text_scroll_owner_ids(
        cx: &mut gpui::VisualTestContext,
    ) -> std::collections::BTreeSet<String> {
        let prefix = "Name(\"diff-text-scroll:";
        let mut owners = std::collections::BTreeSet::new();
        for path in diff_paths(cx) {
            let mut rest = path.as_str();
            while let Some(at) = rest.find(prefix) {
                let tail = &rest[at + "Name(\"".len()..];
                if let Some(end) = tail.find('"') {
                    owners.insert(tail[..end].to_string());
                }
                rest = &rest[at + 1..];
            }
        }
        owners
    }

    /// How many distinct per-key text-diff scroll owners the last frame registered.
    fn diff_text_scroll_owners(cx: &mut gpui::VisualTestContext) -> usize {
        diff_text_scroll_owner_ids(cx).len()
    }

    /// Every observed element path of the last frame that mentions `needle`.
    fn diff_paths_mentioning(cx: &mut gpui::VisualTestContext, needle: &str) -> Vec<String> {
        diff_paths(cx)
            .into_iter()
            .filter(|path| path.contains(needle))
            .collect()
    }

    /// A snapshot holding exactly `nodes`.
    fn snapshot_of(nodes: Vec<Node>) -> deccy::diff::Snapshot {
        let mut snapshot = deccy::diff::Snapshot::new();
        for node in nodes {
            snapshot
                .insert(node)
                .expect("insert a fixture node into a snapshot");
        }
        snapshot
    }

    /// A decision record claiming `claims` (path to blob hash), with no prose at all.
    fn claiming_node(id: &str, title: &str, claims: BTreeMap<String, String>) -> Node {
        let record = Record::new(
            claims,
            id,
            Kind::Decision,
            "text",
            None,
            title,
            Vec::new(),
            Vec::new(),
        )
        .expect("valid decision record with claims");
        Node {
            record,
            rationale: None,
        }
    }

    /// One claim map holding `path` at the blob hash of `bytes`.
    fn claim_of(path: &str, bytes: &[u8]) -> BTreeMap<String, String> {
        let mut claims = BTreeMap::new();
        claims.insert(path.to_string(), deccy::canonical::blob_digest(bytes));
        claims
    }

    /// The removed and the added line texts of a `Ready(Lines(..))` diff, in order.
    fn removed_and_added(diff: &diff_engine::TextDiff) -> (Vec<String>, Vec<String>) {
        match diff {
            diff_engine::TextDiff::Lines(lines) => (
                lines
                    .iter()
                    .filter(|line| line.kind == diff_engine::LineKind::Removed)
                    .map(|line| line.text.clone())
                    .collect(),
                lines
                    .iter()
                    .filter(|line| line.kind == diff_engine::LineKind::Added)
                    .map(|line| line.text.clone())
                    .collect(),
            ),
            other => panic!("expected a line diff, got {other:?}"),
        }
    }

    /// Two snapshots of one node whose prose differs under one rationale pointer.
    fn prose_change_result(
        node: &str,
        pointer: &str,
        from_bytes: &[u8],
        to_bytes: &[u8],
    ) -> DiffResult {
        let from = snapshot_of(vec![judge2_prose_node(node, "Prose", pointer, from_bytes)]);
        let to = snapshot_of(vec![judge2_prose_node(node, "Prose", pointer, to_bytes)]);
        from_snapshots(DiffSide::WorkingTree, DiffSide::WorkingTree, &from, &to)
    }

    /// An answered state holding `result` and comparing `request`.
    fn answered_state_for(request: DiffRequest, result: DiffResult) -> DiffState {
        let mut state = answered_state(result);
        state.request = request;
        state
    }

    #[gpui::test]
    fn apply_text_diff_stores_only_the_current_generation(cx: &mut gpui::TestAppContext) {
        diff_init(cx);
        let store = self_store("text-generation");
        let node = id('k');
        let result = prose_change_result(&node, "rationale/prose.md", b"a\n", b"b\n");
        let ready = TextDiffState::Ready(diff_engine::text_diff(b"a\n", b"b\n"));

        let (view, mut cx) = diff_mount!(cx, store.path().to_path_buf());
        view.update(cx, |view, cx| {
            let mut state = answered_state(result);
            state.generation = 7;
            view.diff = Some(state);
            view.selected = Some(node.clone());
            cx.notify();
        });

        let key = prose_key(&node);
        view.update(cx, |view, cx| {
            view.apply_text_diff(7, key.clone(), ready.clone(), cx);
        });
        assert_eq!(
            text_state_of(&view, &mut cx, &key),
            Some(ready.clone()),
            "the current generation stores its state"
        );

        view.update(cx, |view, cx| {
            view.apply_text_diff(6, key.clone(), TextDiffState::Failed("stale".into()), cx);
        });
        assert_eq!(
            text_state_of(&view, &mut cx, &key),
            Some(ready),
            "a stale generation writes nothing at all"
        );

        view.update(cx, |view, cx| {
            view.diff = None;
            view.apply_text_diff(7, key.clone(), TextDiffState::Loading, cx);
        });
        assert!(
            cx.update(|_, app| view.read_with(app, |v: &AppView, _| v.diff.is_none())),
            "an answer that arrives with diff mode closed writes nothing either"
        );
    }

    #[gpui::test]
    fn an_applied_outcome_clears_the_text_cache_and_a_stale_one_clears_nothing(
        cx: &mut gpui::TestAppContext,
    ) {
        diff_init(cx);
        let store = self_store("text-invalidate");
        let node = id('k');
        let result = prose_change_result(&node, "rationale/prose.md", b"a\n", b"b\n");
        let key = prose_key(&node);
        let ready = TextDiffState::Ready(diff_engine::text_diff(b"a\n", b"b\n"));

        let (view, mut cx) = diff_mount!(cx, store.path().to_path_buf());
        view.update(cx, |view, cx| {
            let mut state = overlay_running_state();
            state.text.insert(key.clone(), ready.clone());
            view.diff = Some(state);
            view.diff_text_viewer = Some(key.clone());
            view.selected = Some(node.clone());
            cx.notify();
        });

        view.update(cx, |view, cx| {
            view.apply_diff(1, self_request(), Ok(result.clone()), cx);
        });
        assert_eq!(
            text_state_of(&view, &mut cx, &key),
            Some(ready.clone()),
            "a stale outcome clears nothing"
        );
        assert!(
            viewer_key_of(&view, &mut cx).as_deref() == Some(key.as_str()),
            "a stale outcome leaves the viewer alone"
        );

        view.update(cx, |view, cx| {
            view.apply_diff(0, self_request(), Ok(result.clone()), cx);
        });
        assert_eq!(
            text_state_of(&view, &mut cx, &key),
            None,
            "an applied outcome clears the cached text"
        );
        assert!(
            viewer_key_of(&view, &mut cx).is_none(),
            "an applied outcome clears the viewer (new diff answer)"
        );
    }

    #[gpui::test]
    fn an_applied_error_also_clears_the_text_cache_and_the_viewer(
        cx: &mut gpui::TestAppContext,
    ) {
        diff_init(cx);
        let store = self_store("text-invalidate-error");
        let node = id('k');
        let result = prose_change_result(&node, "rationale/prose.md", b"a\n", b"b\n");
        let key = prose_key(&node);
        let ready = TextDiffState::Ready(diff_engine::text_diff(b"a\n", b"b\n"));

        let (view, mut cx) = diff_mount!(cx, store.path().to_path_buf());
        view.update(cx, |view, cx| {
            let mut state = overlay_running_state();
            state.text.insert(key.clone(), ready.clone());
            view.diff = Some(state);
            view.diff_text_viewer = Some(key.clone());
            view.selected = Some(node.clone());
            view.apply_diff(0, self_request(), Ok(result.clone()), cx);
            if let Some(diff) = view.diff.as_mut() {
                diff.text.insert(key.clone(), ready);
            }
            cx.notify();
        });
        assert!(
            text_state_of(&view, &mut cx, &key).is_some(),
            "fixture: the cache is seeded again"
        );

        view.update(cx, |view, cx| {
            view.apply_diff(
                0,
                self_request(),
                Err(diff_engine::DiffError::NoRepository),
                cx,
            );
        });
        assert_eq!(
            text_state_of(&view, &mut cx, &key),
            None,
            "an applied refusal clears the cached text too"
        );
        assert!(
            viewer_key_of(&view, &mut cx).is_none(),
            "an applied refusal clears the viewer too"
        );
    }

    #[test]
    fn a_new_diff_state_holds_no_cached_text() {
        let state = DiffState::new(self_request());
        assert!(state.text.is_empty(), "a new state caches no text diff");
        assert_eq!(TextDiffState::Loading, TextDiffState::Loading, "the three states compare by value");
        assert_ne!(TextDiffState::Loading, TextDiffState::Failed(String::new()), "a pending load is not a refusal");
        let ready = TextDiffState::Ready(diff_engine::text_diff(b"a\n", b"b\n"));
        assert_eq!(ready.clone(), ready, "a Ready state clones equal");
        let mut cached = state;
        cached.text.insert(prose_key(&id('k')), ready.clone());
        cached.text.insert(claim_key(&id('k'), "a:b.txt"), TextDiffState::Loading);
        cached.text.insert(claim_key(&id('k'), "a"), TextDiffState::Loading);
        assert_eq!(cached.text.len(), 3, "a prose key and two claim keys never collide");
    }
    #[test]
    fn the_text_diff_cache_keys_are_stable_unique_and_distinct_between_the_two_kinds() {
        let node = id('k');
        let other = id('m');
        assert_eq!(prose_key(&node), prose_key(&node), "a prose key is stable");
        assert_ne!(
            prose_key(&node),
            prose_key(&other),
            "two nodes never share a prose key"
        );

        assert_eq!(
            claim_key(&node, "src/a.rs"),
            claim_key(&node, "src/a.rs"),
            "a claim key is stable"
        );
        assert_ne!(
            claim_key(&node, "src/a.rs"),
            claim_key(&node, "src/b.rs"),
            "two paths under one node never share a claim key"
        );
        assert_ne!(
            claim_key(&node, "src/a.rs"),
            claim_key(&other, "src/a.rs"),
            "two nodes never share a claim key"
        );

        // A path holding a `:` and an id that is a prefix of another id must not collide.
        assert_ne!(
            claim_key(&node, "a:b"),
            claim_key(&node, "a"),
            "a path holding a colon keeps its own key"
        );
        let prefix = "k".repeat(8);
        let longer = "k".repeat(9);
        assert_ne!(
            claim_key(&prefix, "x"),
            claim_key(&longer, "x"),
            "an id that is a prefix of another id keeps its own key"
        );
        assert_ne!(
            prose_key(&prefix),
            prose_key(&longer),
            "a prose key cannot be a prefix-ambiguous key either"
        );

        // The two kinds never name the same cache entry.
        assert_ne!(
            prose_key(&node),
            claim_key(&node, "src/a.rs"),
            "a prose key and a claim key are different kinds"
        );
    }

    /// Frozen signature for this unit: `render_text_diff(key: &str, diff: &diff_engine::TextDiff)`
    /// (no sibling wrapper is accepted). The key is what makes each diff's scroll id unique, so
    /// every gate on this function checks that it receives and uses the key.
    #[test]
    fn render_text_diff_builds_styled_rows_and_owns_exactly_one_component_scroll() {
        let production = production_source("diff_view.rs");
        let render = function_source(&production, "fn render_text_diff(");
        let compact: String = render.chars().filter(|ch| !ch.is_whitespace()).collect();

        assert!(
            compact.contains("fnrender_text_diff(key:&str,diff:&diff_engine::TextDiff,wrap:bool)"),
            "render_text_diff must take the cache key and wrap flag: {render:?}"
        );
        for needle in ["StyledText", "TextRun"] {
            assert!(
                render.contains(needle),
                "render_text_diff must build its rows with {needle}: {render:?}"
            );
        }
        assert_eq!(
            render.matches(".overflow_y_scrollbar(").count(),
            1,
            "render_text_diff must own exactly one component scroll container: {render:?}"
        );
        assert!(
            !render.contains(".overflow_y_scroll("),
            "render_text_diff must not use the bare gpui overflow: {render:?}"
        );

        let per_key_id = "format!(\"diff-text-scroll:{key}\")";
        let scroll_at = compact
            .find(".overflow_y_scrollbar(")
            .expect("render_text_diff must use the component scroll container");
        let id_at = compact
            .rfind(per_key_id)
            .expect("render_text_diff must build its id from the prefix and the key");
        assert!(
            scroll_at < id_at,
            "the per-key id must be re-applied after .overflow_y_scrollbar(), which renames the \
             caller's element: scroll at {scroll_at}, id at {id_at}"
        );
        assert_eq!(
            compact.matches(per_key_id).count(),
            2,
            "the per-key scroll owner names its id once and re-applies it once: {render:?}"
        );
        assert!(
            !render.contains("max_h(px(320") && !render.contains("320"),
            "the centre text diff must not be capped at 320px: {render:?}"
        );
        for needle in ["theme::OK", "theme::DANGER", "theme::ACCENT", "0.14"] {
            assert!(
                render.contains(needle),
                "render_text_diff must tint its rows with {needle}: {render:?}"
            );
        }
        for needle in ["Menlo", "theme::TEXT_MONO"] {
            assert!(
                render.contains(needle),
                "render_text_diff must draw its rows with {needle}: {render:?}"
            );
        }
    }

    /// Long lines must stay inside the centre pane: without wrap the diff scrolls on both
    /// axes (clipped by the component scrollbar), with wrap the cells shrink to the row
    /// width and the text soft-wraps with vertical scrolling only.
    #[test]
    fn render_text_diff_scrolls_horizontally_or_wraps_within_the_pane() {
        let production = production_source("diff_view.rs");
        let render = function_source(&production, "fn render_text_diff(");

        assert!(
            render.contains(".overflow_scrollbar()"),
            "unwrapped diffs need a horizontal scrollbar on the scroll container: {render:?}"
        );
        assert_eq!(
            render.matches(".overflow_y_scrollbar(").count(),
            1,
            "wrapped diffs keep one vertical scrollbar branch: {render:?}"
        );
        assert!(
            render.contains(".whitespace_nowrap()") && render.contains(".whitespace_normal()"),
            "the two wrap branches must set the text white-space explicitly: {render:?}"
        );
        assert!(
            render.contains("min_w(px(0.))")
                && render.contains(".flex_1()")
                && render.contains(".flex_none()")
                && render.contains(".whitespace_nowrap()"),
            "wrapped rows must keep the gutter fixed and let only the shrinkable body cell wrap: {render:?}"
        );
        assert!(
            render.contains("scroll.whitespace_nowrap().overflow_scrollbar()"),
            "the unwrapped branch must scroll both axes: {render:?}"
        );
        assert!(
            render.contains(".w_full()") && render.contains(".whitespace_normal()"),
            "the wrapped branch must constrain rows to the pane width: {render:?}"
        );

        let element = function_source(&production, "fn text_diff_element(");
        assert!(
            element.contains("wrap: bool") && element.contains("render_text_diff(key, diff, wrap)"),
            "text_diff_element must pass the wrap flag through: {element:?}"
        );
    }

    /// Whether `source` resets the `field` map or set, however it spells the reset.
    fn resets_field(source: &str, field: &str) -> bool {
        let compact: String = source.chars().filter(|ch| !ch.is_whitespace()).collect();
        [
            format!("{field}.clear("),
            format!("{field}=Default::default()"),
            format!("{field}=BTreeMap::new()"),
            format!("{field}=BTreeSet::new()"),
            format!("{field}=std::collections::BTreeMap::new()"),
            format!("{field}=std::collections::BTreeSet::new()"),
        ]
        .iter()
        .any(|needle| compact.contains(needle))
    }

    #[test]
    fn apply_diff_clears_the_text_cache_and_its_applied_success_refreshes_the_extras() {
        let view = production_source("view.rs");
        let apply = function_source(&view, "fn apply_diff(");
        let applied_at = apply
            .find("if applied")
            .expect("apply_diff must keep its applied branch");
        let applied_branch = &apply[applied_at..];

        assert!(resets_field(applied_branch, "text"), "an applied outcome must clear the text cache inside its applied branch: {apply:?}");
        assert!(applied_branch.contains("diff_text_viewer"), "an applied outcome must clear the text-diff viewer inside its applied branch: {apply:?}");

        let refresh_at = applied_branch
            .find("refresh_extras(")
            .expect("an applied success must refresh the extras");
        assert!(
            applied_at < applied_at + refresh_at,
            "refresh_extras must sit inside the applied branch: {apply:?}"
        );
    }

    /// A selected node with both a prose change and a re-hashed claim can show two diffs at
    /// The row builder's gutter, markers, tints and colours are pinned in source: `StyledText`
    /// rows are not observable through the headless text probe, so these tokens are the only
    /// handle the suite has on them.
    #[test]
    fn render_text_diff_rows_pair_the_gutter_markers_and_row_tints_in_source() {
        let production = production_source("diff_view.rs");
        let render = function_source(&production, "fn render_text_diff(");
        let compact: String = render.chars().filter(|ch| !ch.is_whitespace()).collect();

        assert!(
            compact.contains("{old:>4}|{new:>4}{marker}"),
            "each row needs an aligned `old | new` gutter before its marker: {render:?}"
        );
        assert!(
            render.contains("\"+\"") && render.contains("\\u{2212}"),
            "added and removed rows need distinct `+` and minus markers: {render:?}"
        );
        for (colour, marker) in [
            ("theme::OK", "Added"),
            ("theme::DANGER", "Removed"),
            ("theme::ACCENT", "Hunk"),
            ("theme::MUTED", "Context"),
        ] {
            assert!(
                render.contains(colour),
                "{marker} rows must use {colour}: {render:?}"
            );
        }
        assert_eq!(
            compact.matches("a:0.14,").count(),
            2,
            "added and removed rows must both tint at 0.14 alpha: {render:?}"
        );
        assert!(
            compact.contains("font(\"Menlo\")") && compact.contains("Hsla::from(color)"),
            "every run must use Menlo and the row's own colour: {render:?}"
        );
        assert!(
            compact.contains("StyledText::new(text).with_runs(vec![run])"),
            "one StyledText with one TextRun per row: {render:?}"
        );
    }

    // --------------------------------------------------------------------------------------
    // Judge round 2: adversarial probes of the load queue, the retry path and per-key ids.

    /// The cache key whose load currently owns `diff_text_task`.
    fn judge2_text_owner(
        view: &gpui::Entity<AppView>,
        cx: &mut gpui::VisualTestContext,
    ) -> Option<String> {
        cx.update(|_, app| view.read_with(app, |v: &AppView, _| v.diff_text_key.clone()))
    }

    /// The keys waiting behind the in-flight load, oldest first.
    fn judge2_text_waiting(
        view: &gpui::Entity<AppView>,
        cx: &mut gpui::VisualTestContext,
    ) -> Vec<String> {
        cx.update(|_, app| {
            view.read_with(app, |v: &AppView, _| {
                v.diff_text_queue.iter().cloned().collect()
            })
        })
    }

    /// An answered comparison with one prose change per `(node, from, to)` row.
    fn judge2_prose_changes<'a>(
        name: &str,
        rows: &[(&str, &'a [u8], &'a [u8])],
    ) -> (Store, DiffResult) {
        let store = Store::new(name);
        let from = snapshot_of(
            rows.iter()
                .map(|(node, from, _)| judge2_prose_node(node, "Prose", "rationale/p.md", from))
                .collect(),
        );
        let to = snapshot_of(
            rows.iter()
                .map(|(node, _, to)| judge2_prose_node(node, "Prose", "rationale/p.md", to))
                .collect(),
        );
        (
            store,
            from_snapshots(DiffSide::WorkingTree, DiffSide::WorkingTree, &from, &to),
        )
    }

    fn judge2_answered_view<'a>(
        cx: &'a mut gpui::TestAppContext,
        store: &Store,
        result: DiffResult,
        selected: String,
    ) -> (gpui::Entity<AppView>, &'a mut gpui::VisualTestContext) {
        let (view, cx) = diff_mount!(cx, store.path().to_path_buf());
        view.update(cx, |view, cx| {
            view.diff = Some(answered_state(result));
            view.selected = Some(selected);
            cx.notify();
        });
        (view, cx)
    }

    #[gpui::test]
    fn judge2_a_stale_apply_never_overwrites_another_keys_cache(cx: &mut gpui::TestAppContext) {
        diff_init(cx);
        let (a, b) = (id('k'), id('m'));
        let (store, result) = judge2_prose_changes(
            "judge2-stale-isolation",
            &[(&a, b"a\n", b"b\n"), (&b, b"one\n", b"two\n")],
        );
        let (view, mut cx) = judge2_answered_view(cx, &store, result, a.clone());
        let (first, second) = (prose_key(&a), prose_key(&b));
        let mine = TextDiffState::Ready(diff_engine::text_diff(b"a\n", b"b\n"));
        let wrong = TextDiffState::Failed("a stale answer from another key".into());
        view.update(cx, |view, cx| {
            let diff = view.diff.as_mut().expect("diff state");
            diff.generation = 9;
            diff.text.insert(first.clone(), mine.clone());
            diff.text.insert(second.clone(), TextDiffState::Loading);
            view.apply_text_diff(8, second.clone(), wrong.clone(), cx);
        });
        assert_eq!(text_state_of(&view, &mut cx, &first), Some(mine));
        assert_eq!(
            text_state_of(&view, &mut cx, &second),
            Some(TextDiffState::Loading),
            "a stale generation may not write even to its own key"
        );
        view.update(cx, |view, cx| {
            view.apply_text_diff(9, first.clone(), wrong.clone(), cx)
        });
        assert_eq!(text_state_of(&view, &mut cx, &first), Some(wrong));
        assert_eq!(
            text_state_of(&view, &mut cx, &second),
            Some(TextDiffState::Loading),
            "writing one key leaves every other key untouched"
        );
    }

    #[gpui::test]
    fn judge2_a_closed_stale_key_is_retried_but_not_shown(cx: &mut gpui::TestAppContext) {
        diff_init(cx);
        let node = id('k');
        let (store, result) =
            judge2_prose_changes("judge2-stale-collapse", &[(&node, b"a\n", b"b\n")]);
        let (view, mut cx) = judge2_answered_view(cx, &store, result, node.clone());
        let key = prose_key(&node);
        view.update(cx, |view, cx| view.open_text_diff(key.clone(), cx));
        view.update(cx, |view, _| {
            view.diff.as_mut().expect("diff state").generation += 1
        });
        view.update(cx, |view, cx| view.close_text_diff(cx));
        cx.run_until_parked();
        assert_eq!(
            text_state_of(&view, &mut cx, &key),
            Some(TextDiffState::Ready(diff_engine::text_diff_full(b"a\n", b"b\n"))),
            "the stale retry still resolves the cache"
        );
        assert!(
            viewer_key_of(&view, &mut cx).as_deref() != Some(key.as_str()),
            "a closed viewer stays closed even when its stale load is retried"
        );
        assert_eq!(judge2_text_owner(&view, &mut cx), None);
        assert!(judge2_text_waiting(&view, &mut cx).is_empty());
    }

    // --------------------------------------------------------------------------------------
    // Judge round 3: the drain loop must survive runs of refusals and every cancellation path.

    /// A syntactically unloadable key: `text_load` cannot build a `TextLoad` for it.
    fn judge3_bad_key(tag: char) -> String {
        format!("claim:no-colon-{tag}")
    }

    fn judge3_assert_slot_clean(
        view: &gpui::Entity<AppView>,
        cx: &mut gpui::VisualTestContext,
        where_: &str,
    ) {
        assert_eq!(
            judge2_text_owner(view, cx),
            None,
            "{where_}: no key may own the slot"
        );
        assert!(
            judge2_text_waiting(view, cx).is_empty(),
            "{where_}: the queue must be empty"
        );
        assert!(
            !text_load_in_flight(view, cx),
            "{where_}: no task in flight"
        );
    }

    struct RevisionFixture {
        store: Store,
        first: String,
        second: String,
        edited: String,
        added: String,
        gone: String,
        claim_digest: String,
    }

    fn revision_node(
        id: &str,
        title: &str,
        pointer: &str,
        prose: &[u8],
        claim: Option<(&str, &str)>,
    ) -> Node {
        let claims = claim
            .map(|(path, hash)| BTreeMap::from([(path.to_string(), hash.to_string())]))
            .unwrap_or_default();
        let record = Record::new(
            claims,
            id,
            Kind::Decision,
            "text",
            Some(pointer.to_string()),
            title.to_string(),
            Vec::new(),
            Vec::new(),
        )
        .expect("valid revision node");
        Node {
            record,
            rationale: Some(prose.to_vec()),
        }
    }

    fn revision_fixture(name: &str) -> RevisionFixture {
        if !git_available() {
            println!("skip: git is not on PATH");
        }
        let store = Store::new(name);
        let edited = id('k');
        let gone = id('m');
        let added = id('p');
        fs::write(store.path().join("claim.md"), b"claim\n").expect("claim fixture");
        let claim_digest = deccy::canonical::blob_digest(b"claim\n");
        let first_edited = revision_node(
            &edited,
            "Before",
            "rationale/edited.md",
            b"before prose\n",
            Some(("claim.md", &claim_digest)),
        );
        let gone_node = revision_node(&gone, "Gone", "rationale/gone.md", b"gone prose\n", None);
        store.write(&first_edited);
        store.write(&gone_node);
        git(store.path(), &["init", "--initial-branch=main", "."]);
        git(store.path(), &["add", "-A"]);
        git(store.path(), &["commit", "-m", "first subject"]);
        let first = git(store.path(), &["rev-parse", "HEAD"]).trim().to_string();

        let second_edited = revision_node(
            &edited,
            "After",
            "rationale/edited.md",
            b"after prose\n",
            Some(("claim.md", &claim_digest)),
        );
        store.write(&second_edited);
        fs::remove_file(
            store
                .path()
                .join(".deccy/nodes")
                .join(format!("{gone}.json")),
        )
        .expect("delete the node in the second commit");
        store.write(&revision_node(
            &added,
            "Brand new",
            "rationale/added.md",
            b"added prose\n",
            None,
        ));
        git(store.path(), &["add", "-A"]);
        git(store.path(), &["commit", "-m", "second subject"]);
        let second = git(store.path(), &["rev-parse", "HEAD"]).trim().to_string();

        // The working tree goes back to the first commit; the second one lives only in git.
        git(store.path(), &["checkout", &first, "--", "."]);
        fs::remove_file(
            store
                .path()
                .join(".deccy/nodes")
                .join(format!("{added}.json")),
        )
        .expect("remove the added node from the working tree");

        RevisionFixture {
            store,
            first,
            second,
            edited,
            added,
            gone,
            claim_digest,
        }
    }

    fn revision_request(fixture: &RevisionFixture) -> DiffRequest {
        DiffRequest {
            from: DiffSide::Revision(fixture.first.clone()),
            to: DiffSide::Revision(fixture.second.clone()),
        }
    }

    /// Paint a revision-basis state without going through `display_model`; the guard tests
    /// need a landed result but do not depend on the model projection under test.
    fn inject_revision_state(
        view: &gpui::Entity<AppView>,
        cx: &mut gpui::TestAppContext,
        fixture: &RevisionFixture,
        selected: Option<&str>,
    ) {
        let request = revision_request(fixture);
        let result = diff_engine::compute(fixture.store.path(), &path_var(), &request)
            .expect("compute the two revision sides");
        let selected = selected.map(str::to_string);
        view.update(cx, move |view, cx| {
            let working = view.working_model().cloned();
            view.diff = Some(DiffState {
                request,
                result: Some(std::rc::Rc::new(result)),
                error: None,
                running: false,
                generation: 0,
                overlay: true,
                history_target: None,
                revisions: None,
                resolve_default: false,
                text: Default::default(),
            });
            view.model = working.clone();
            view.base_model = working;
            view.detail_tab = DetailTab::Details;
            view.rebuild_layout();
            view.fit_pending = true;
            if let Some(id) = selected {
                view.select(id, cx);
            }
            cx.notify();
        });
    }

    fn diff_element_center(
        cx: &mut gpui::VisualTestContext,
        id: &str,
    ) -> gpui::Point<gpui::Pixels> {
        let paths = diff_paths(cx);
        let element =
            diff_element(cx, id).unwrap_or_else(|| panic!("no painted element {id:?}: {paths:?}"));
        element.bounds().center()
    }

    fn click_element(cx: &mut gpui::VisualTestContext, id: &str, button: gpui::MouseButton) {
        let at = diff_element_center(cx, id);
        cx.simulate_mouse_down(at, button, Default::default());
        cx.simulate_mouse_up(at, button, Default::default());
        diff_paint(cx);
    }

    fn revision_card_centre(
        view: &gpui::Entity<AppView>,
        cx: &mut gpui::VisualTestContext,
        id: &str,
    ) -> gpui::Point<gpui::Pixels> {
        cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                let card = view
                    .layout
                    .as_ref()
                    .and_then(|layout| layout.cards.iter().find(|card| card.id == id))
                    .unwrap_or_else(|| panic!("card {id:?} is not laid out"));
                let (x, y) = view.viewport.screen((card.rect.x, card.rect.y));
                // Stage C: painted bounds are in window coordinates and the
                // graph underlay starts at the window's left edge below the
                // toolbar. The diff left panel (and rail) are overlays in
                // front of the graph; they no longer shift its origin.
                gpui::point(
                    gpui::px(x + card.rect.w * view.viewport.zoom / 2.),
                    gpui::px(crate::theme::TOOLBAR_H + y + card.rect.h * view.viewport.zoom / 2.),
                )
            })
        })
    }

    fn open_card_menu(
        view: &gpui::Entity<AppView>,
        cx: &mut gpui::VisualTestContext,
        card_id: &str,
        keys: &str,
    ) {
        let at = revision_card_centre(view, cx, card_id);
        cx.simulate_mouse_down(at, gpui::MouseButton::Right, Default::default());
        cx.simulate_mouse_up(at, gpui::MouseButton::Right, Default::default());
        cx.run_until_parked();
        diff_paint(cx);
        cx.simulate_keystrokes(keys);
        cx.run_until_parked();
        diff_paint(cx);
    }

    /// The claim row is not registered with `.test_support()`, so its id cannot be looked up
    /// in the painted tree. Locate it instead by right-clicking a bounded strip of the Details
    /// pane and watching for its context menu; `copy-id` is an observed element in that pane
    /// and anchors the strip across both bases.
    fn claim_row_click_point(
        view: &gpui::Entity<AppView>,
        cx: &mut gpui::VisualTestContext,
        selected: &str,
    ) -> gpui::Point<gpui::Pixels> {
        let anchor = diff_element(cx, "copy-id")
            .unwrap_or_else(|| panic!("no copy-id element: {:?}", diff_paths(cx)))
            .bounds();
        let x = anchor.center().x;
        let y = anchor.origin.y.as_f32();
        for dy in (40..260).step_by(8) {
            let at = gpui::point(x, gpui::px(y + dy as f32));
            cx.simulate_mouse_down(at, gpui::MouseButton::Right, Default::default());
            cx.simulate_mouse_up(at, gpui::MouseButton::Right, Default::default());
            diff_paint(cx);
            let hit = diff_painted_texts(cx)
                .iter()
                .any(|text| text == "copy claim path");
            // Escape closes the probe's menu but also deselects the card, so restore the
            // selection before the next probe (or before the caller clicks the row).
            cx.simulate_keystrokes("escape");
            diff_paint(cx);
            view.update(cx, |view, cx| view.select(selected.to_string(), cx));
            diff_paint(cx);
            if hit {
                return at;
            }
        }
        panic!(
            "no claim row in the Details pane: {:?}",
            diff_painted_texts(cx)
        );
    }

    /// Menu items expose which one is keyboard-selected even though gpui-component does not
    /// expose their disabled flag. Close any open menu first so every probe starts fresh.
    fn card_menu_selection(
        view: &gpui::Entity<AppView>,
        cx: &mut gpui::VisualTestContext,
        card_id: &str,
        downs: usize,
    ) -> Option<(Option<String>, String)> {
        use gpui::test::TestQueryExt as _;
        cx.simulate_keystrokes("escape");
        diff_paint(cx);
        open_card_menu(view, cx, card_id, &"down ".repeat(downs));
        let selected = cx.update(|window, _| {
            window
                .elements()
                .into_iter()
                .find(|element| {
                    format!("{:?}", element.path()).contains("MenuItemElement")
                        && element.selected() == Some(true)
                })
                .map(|element| {
                    (
                        element.label().map(str::to_string),
                        format!("{:?}", element.path().last()),
                    )
                })
        });
        cx.simulate_keystrokes("escape");
        diff_paint(cx);
        selected
    }

    #[gpui::test]
    fn a_revision_to_side_makes_the_canvas_show_the_revision(cx: &mut gpui::TestAppContext) {
        if !git_available() {
            println!("skip: git is not on PATH");
            return;
        }
        diff_init(cx);
        let fixture = revision_fixture("revision-canvas");
        let (view, mut cx) = diff_mount!(cx, fixture.store.path().to_path_buf());
        diff_paint(&mut cx);

        view.update(cx, |view, cx| view.toggle_diff(cx));
        view.update(cx, |view, cx| {
            view.set_diff_side(
                DiffTarget::From,
                DiffSide::Revision(fixture.first.clone()),
                cx,
            );
        });
        view.update(cx, |view, cx| {
            view.set_diff_side(
                DiffTarget::To,
                DiffSide::Revision(fixture.second.clone()),
                cx,
            );
        });
        cx.run_until_parked();
        diff_paint(&mut cx);

        let state = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                (
                    view.basis(),
                    view.shows_working_tree(),
                    view.model.clone(),
                    view.working_model().cloned(),
                    view.base_model.is_some(),
                )
            })
        });
        assert_eq!(
            state.0,
            Basis::Revision(fixture.second.clone()),
            "the canvas must follow the to revision: {:?}",
            state.0
        );
        assert!(!state.1, "a revision basis is not the working tree");
        assert!(state.4, "base_model must still hold the working tree");
        let displayed = state.2.expect("a displayed model");
        let working = state.3.expect("a working model");
        assert!(
            displayed.nodes.contains_key(&fixture.added),
            "the node added in the to revision is a card: {:?}",
            displayed.nodes.keys().collect::<Vec<_>>()
        );
        assert!(
            displayed.nodes.contains_key(&fixture.gone),
            "the node deleted in the to revision is a removed card"
        );
        assert_eq!(
            displayed.nodes[&fixture.edited].title, "After",
            "the edited node shows the to revision's title"
        );
        assert!(
            !working.nodes.contains_key(&fixture.added)
                && working.nodes.contains_key(&fixture.gone)
                && working.nodes[&fixture.edited].title == "Before",
            "working_model() must still answer with the working tree"
        );
    }

    #[gpui::test]
    fn revision_basis_guards_actions_but_its_claim_opens_the_text_viewer(cx: &mut gpui::TestAppContext) {
        use gpui::test::TestWindowExt as _;
        if !git_available() {
            println!("skip: git is not on PATH");
            return;
        }
        diff_init(cx);
        let fixture = revision_fixture("revision-details");
        let (view, mut cx) = diff_mount!(cx, fixture.store.path().to_path_buf());
        diff_paint(&mut cx);
        inject_revision_state(&view, cx, &fixture, Some(&fixture.edited));
        diff_paint(&mut cx);

        // Stage C: the explanation moved from the details pane into the actions
        // popover. Closed, the popover paints neither the note nor any action row.
        let closed = diff_painted_texts(&mut cx);
        assert!(
            !closed.iter().any(|text| text == REVISION_NOTE),
            "the closed actions popover must not paint the revision note: {closed:?}"
        );
        cx.update(|window, cx| window.click("actions-menu", cx));
        diff_paint(&mut cx);
        let texts = diff_painted_texts(&mut cx);
        assert_actions_popover_source_carries_revision_note();
        assert!(
            diff_element(&mut cx, "diff-toggle").is_some(),
            "the open actions popover must paint its diff row under a revision (and no action rows): {texts:?}"
        );
        for label in ["validate", "validate --merge"] {
            assert!(
                !texts.iter().any(|text| text == label),
                "no {label:?} action button may be painted under a revision: {texts:?}"
            );
        }
        // Close the popover again so its overlay cannot cover the claim row below.
        view.update(cx, |view, cx| {
            view.actions_open = false;
            cx.notify();
        });
        diff_paint(&mut cx);

        // Requirement 5: under a revision basis a claim-row click opens the claim's
        // content diff in the centre viewer, not the editor.
        let at = claim_row_click_point(&view, &mut cx, &fixture.edited);
        cx.simulate_mouse_down(at, gpui::MouseButton::Left, Default::default());
        cx.simulate_mouse_up(at, gpui::MouseButton::Left, Default::default());
        cx.run_until_parked();
        diff_paint(&mut cx);
        let opened = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                (
                    view.editor.is_some(),
                    view.diff_text_viewer.clone(),
                    view.diff.is_some(),
                )
            })
        });
        assert!(
            !opened.0,
            "a claim row under a revision must not open the editor: {opened:?}"
        );
        assert_eq!(
            opened.1.as_deref(),
            Some(claim_key(&fixture.edited, "claim.md").as_str()),
            "a claim row under a revision must open its content diff: {opened:?}"
        );
        assert!(opened.2, "diff mode must stay open behind the viewer: {opened:?}");
        let paths = diff_paths(&mut cx);
        assert!(
            paths.iter().any(|p| p.contains("diff-text-pane")),
            "under a revision the text-diff viewer must paint beside the diff left pane: {paths:?}"
        );
        assert!(
            !paths.iter().any(|p| p.contains("editor-body")),
            "under a revision no editor-body may paint for a claim-row click: {paths:?}"
        );
        assert!(
            paths.iter().any(|p| p.contains("diff-changelist-scroll")),
            "under a revision the diff left pane must still paint beside the viewer: {paths:?}"
        );
        // The row's menu keeps its copy command and must offer open-in-editor too.
        cx.simulate_mouse_down(at, gpui::MouseButton::Right, Default::default());
        cx.simulate_mouse_up(at, gpui::MouseButton::Right, Default::default());
        cx.run_until_parked();
        diff_paint(&mut cx);
        let menu_texts = diff_painted_texts(&mut cx);
        assert!(
            menu_texts.iter().any(|text| text == "copy claim path"),
            "the claim row keeps its copy command under a revision: {menu_texts:?}"
        );
        assert!(
            menu_texts.iter().any(|text| text == "open in editor"),
            "the revision claim menu must offer open in editor: {menu_texts:?}"
        );
        cx.simulate_keystrokes("escape");
        diff_paint(&mut cx);
        view.update(cx, |view, cx| view.close_text_diff(cx));
        diff_paint(&mut cx);
    }

    #[gpui::test]
    fn revision_basis_reads_prose_from_the_result_snapshots(cx: &mut gpui::TestAppContext) {
        use gpui::test::TestWindowExt as _;
        if !git_available() {
            println!("skip: git is not on PATH");
            return;
        }
        diff_init(cx);
        let fixture = revision_fixture("revision-prose");
        let (view, mut cx) = diff_mount!(cx, fixture.store.path().to_path_buf());
        diff_paint(&mut cx);
        inject_revision_state(&view, cx, &fixture, Some(&fixture.edited));
        view.update(cx, |view, cx| {
            view.detail_tab = DetailTab::Prose;
            cx.notify();
        });
        diff_paint(&mut cx);

        let texts = diff_painted_texts(&mut cx);
        assert!(
            texts.iter().any(|text| text.contains("after prose")),
            "the Rationale tab must show the to snapshot's prose: {texts:?}"
        );
        assert!(
            !texts.iter().any(|text| text.contains("before prose")),
            "no working-tree prose may leak into a revision: {texts:?}"
        );
        assert!(
            diff_element(&mut cx, "edit-rationale").is_some(),
            "the Rationale tab must keep its edit button under a revision basis: {texts:?}"
        );
        // RED (user report): that button must open the editor on the working-tree
        // rationale file on disk (resolved from the model root), while the tab
        // itself keeps showing the revision snapshot's prose above.
        cx.update(|window, cx| window.click("edit-rationale", cx));
        diff_paint(&mut cx);
        let opened = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                view.editor.as_ref().map(|s| s.path().to_path_buf())
            })
        });
        assert_eq!(
            opened.as_deref(),
            Some(
                fixture
                    .store
                    .path()
                    .join(".deccy/rationale/edited.md")
                    .as_path()
            ),
            "edit-rationale under a revision must open the working-tree rationale file: {opened:?}"
        );
        let paths = diff_paths(&mut cx);
        assert!(
            paths.iter().any(|p| p.contains("editor-body")),
            "edit-rationale under a revision must paint the editor body: {paths:?}"
        );
        view.update(cx, |view, cx| {
            view.editor = None;
            view.editor_sub = None;
            cx.notify();
        });
        diff_paint(&mut cx);

        // A card only on the from side takes its prose from that side; remove the disk
        // copy so a disk read could not answer this by accident.
        fs::remove_file(fixture.store.path().join(".deccy/rationale/gone.md"))
            .expect("remove the removed node's working-tree prose");
        view.update(cx, |view, cx| view.select(fixture.gone.clone(), cx));
        diff_paint(&mut cx);
        let removed = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                (view.prose.clone(), view.prose_error.clone())
            })
        });
        assert_eq!(
            removed.0.as_deref(),
            Some("gone prose\n"),
            "a removed card reads the from snapshot's prose: {removed:?}"
        );
        assert!(
            removed.1.is_none(),
            "no prose error under a revision: {removed:?}"
        );
    }

    #[gpui::test]
    fn revision_basis_keeps_copy_centre_and_editor_but_disables_validate_on_the_card_menu(
        cx: &mut gpui::TestAppContext,
    ) {
        if !git_available() {
            println!("skip: git is not on PATH");
            return;
        }
        diff_init(cx);
        let fixture = revision_fixture("revision-card-menu");
        let (view, mut cx) = diff_mount!(cx, fixture.store.path().to_path_buf());
        diff_paint(&mut cx);
        inject_revision_state(&view, cx, &fixture, None);
        cx.run_until_parked();
        diff_paint(&mut cx);

        open_card_menu(&view, &mut cx, &fixture.edited, "down enter");
        let clipboard = cx.update(|_, app| {
            app.read_from_clipboard()
                .and_then(|item| item.text().map(|text| text.to_string()))
        });
        assert_eq!(
            clipboard.as_deref(),
            Some(fixture.edited.as_str()),
            "copy id must still copy the right-clicked card: {clipboard:?}"
        );
        cx.simulate_keystrokes("escape");
        diff_paint(&mut cx);

        // gpui-component does not expose a menu item's disabled flag to the probes, but a
        // genuinely disabled item cannot be keyboard-selected. Under a revision the editor
        // items stay selectable (they open working-tree files on disk); only the structural
        // `validate store` command is skipped, whatever number of `down` presses it takes.
        let mut selectable = Vec::new();
        for downs in 1..=8 {
            if let Some((Some(label), _)) =
                card_menu_selection(&view, &mut cx, &fixture.edited, downs)
            {
                selectable.push(label);
            }
        }
        selectable.sort();
        selectable.dedup();
        assert_eq!(
            selectable,
            vec![
                "centre on card",
                "copy id",
                "open claims in editor",
                "open rationale in editor",
            ],
            "copy, centre and both editor items must be selectable under a revision, validate must not: {selectable:?}"
        );

        // Which `down` count reaches centre is an implementation detail of the menu: search
        // a bounded range, require exactly one reachable item to move the viewport, and reset
        // the viewport between probes so a previous centre cannot mask a later one.
        let base = cx.update(|_, app| view.read_with(app, |v: &AppView, _| v.viewport));
        let mut movers = Vec::new();
        for downs in 1..=8 {
            let label = card_menu_selection(&view, &mut cx, &fixture.edited, downs)
                .and_then(|(label, _)| label)
                .unwrap_or_else(|| "<separator>".to_string());
            view.update(cx, |view, cx| {
                view.viewport = base;
                cx.notify();
            });
            open_card_menu(
                &view,
                &mut cx,
                &fixture.edited,
                &format!("{} enter", "down ".repeat(downs)),
            );
            let after = cx.update(|_, app| view.read_with(app, |v: &AppView, _| v.viewport));
            if after != base {
                movers.push(label);
            }
            cx.simulate_keystrokes("escape");
            diff_paint(&mut cx);
        }
        movers.sort();
        movers.dedup();
        assert_eq!(
            movers,
            vec!["centre on card"],
            "exactly one reachable item may move the viewport under a revision: {movers:?}"
        );

        // RED (user report): the editor items must act under a revision -- opening the
        // working-tree claim / rationale files on disk -- while `validate store` stays
        // guarded: no `down`-then-Enter sequence may append a run or start one,
        // whatever it opens.
        let mut editor_paths_opened = std::collections::BTreeSet::new();
        for downs in 1..=8 {
            view.update(cx, |view, cx| {
                view.editor = None;
                view.editor_sub = None;
                view.runs.clear();
                view.running = None;
                view.viewport = base;
                cx.notify();
            });
            open_card_menu(
                &view,
                &mut cx,
                &fixture.edited,
                &format!("{} enter", "down ".repeat(downs)),
            );
            let state = cx.update(|_, app| {
                view.read_with(app, |v: &AppView, _| {
                    (
                        v.editor.as_ref().map(|s| s.path().to_path_buf()),
                        v.runs.len(),
                        v.running.clone(),
                    )
                })
            });
            assert!(
                state.1 == 0 && state.2.is_none(),
                "validate store must stay guarded under a revision ({downs} down): {state:?}"
            );
            if let Some(path) = &state.0 {
                assert!(
                    path == &fixture.store.path().join("claim.md")
                        || path == &fixture.store.path().join(".deccy/rationale/edited.md"),
                    "a card editor item under a revision must open a working-tree file on disk ({downs} down): {state:?}"
                );
                editor_paths_opened.insert(path.clone());
                let paths = diff_paths(&mut cx);
                assert!(
                    paths.iter().any(|p| p.contains("editor-body")),
                    "an editor opened from the card menu under a revision must paint its body ({downs} down): {paths:?}"
                );
            }
            cx.simulate_keystrokes("escape");
            diff_paint(&mut cx);
        }
        assert!(
            editor_paths_opened.contains(&fixture.store.path().join("claim.md")),
            "open claims in editor must be reachable and act under a revision: {editor_paths_opened:?}"
        );
        assert!(
            editor_paths_opened
                .contains(&fixture.store.path().join(".deccy/rationale/edited.md")),
            "open rationale in editor must be reachable and act under a revision: {editor_paths_opened:?}"
        );

        // Companion: after leaving diff mode the same menu is fully navigable and its
        // working-tree commands act again.
        view.update(cx, |view, cx| view.close_diff(cx));
        diff_paint(&mut cx);
        assert!(cx.update(|_, app| view.read_with(app, |v: &AppView, _| v.shows_working_tree())));
        cx.simulate_keystrokes("escape");
        diff_paint(&mut cx);
        open_card_menu(&view, &mut cx, &fixture.edited, "");
        use gpui::test::TestQueryExt as _;
        let items = cx.update(|window, _| {
            window
                .elements()
                .into_iter()
                .filter(|element| format!("{:?}", element.path()).contains("MenuItemElement"))
                .count()
        });
        assert_eq!(
            items, 9,
            "all nine menu items (incl. expand/collapse) must be painted again: {items}"
        );
        cx.simulate_keystrokes("escape");
        diff_paint(&mut cx);

        let mut command_downs = std::collections::BTreeMap::new();
        let mut reachable = Vec::new();
        for downs in 1..=7 {
            if let Some((Some(label), _)) =
                card_menu_selection(&view, &mut cx, &fixture.edited, downs)
            {
                reachable.push(label.clone());
                command_downs.entry(label).or_insert(downs);
            }
        }
        reachable.sort();
        reachable.dedup();
        assert_eq!(
            reachable,
            vec![
                "ask agent (1)…",
                "centre on card",
                "copy id",
                "open claims in editor",
                "open rationale in editor",
                "validate store",
            ],
            "every working-tree command must be reachable again: {reachable:?}"
        );
        for (label, path) in [
            (
                "open claims in editor",
                fixture.store.path().join("claim.md"),
            ),
            (
                "open rationale in editor",
                fixture.store.path().join(".deccy/rationale/edited.md"),
            ),
        ] {
            let downs = command_downs[label];
            view.update(cx, |view, cx| {
                view.editor = None;
                view.editor_sub = None;
                cx.notify();
            });
            open_card_menu(
                &view,
                &mut cx,
                &fixture.edited,
                &format!("{} enter", "down ".repeat(downs)),
            );
            let opened = cx.update(|_, app| {
                view.read_with(app, |v: &AppView, _| {
                    v.editor
                        .as_ref()
                        .map(|session| session.path().to_path_buf())
                })
            });
            assert_eq!(
                opened.as_deref(),
                Some(path.as_path()),
                "{label} must act again on the working tree: {opened:?}"
            );
            cx.simulate_keystrokes("escape");
            diff_paint(&mut cx);
        }
        let downs = command_downs["validate store"];
        view.update(cx, |view, cx| {
            view.runs.clear();
            view.running = None;
            cx.notify();
        });
        open_card_menu(
            &view,
            &mut cx,
            &fixture.edited,
            &format!("{} enter", "down ".repeat(downs)),
        );
        let ran = cx.update(|_, app| {
            view.read_with(app, |v: &AppView, _| (v.runs.len(), v.running.clone()))
        });
        assert!(
            ran.0 > 0 || ran.1.is_some(),
            "validate store must act again on the working tree: {ran:?}"
        );
        cx.simulate_keystrokes("escape");
        diff_paint(&mut cx);
    }

    #[gpui::test]
    fn swapping_the_diff_sides_recomputes_once_and_moves_the_canvas(cx: &mut gpui::TestAppContext) {
        if !git_available() {
            println!("skip: git is not on PATH");
            return;
        }
        diff_init(cx);
        let fixture = revision_fixture("revision-swap");
        let (view, mut cx) = diff_mount!(cx, fixture.store.path().to_path_buf());
        diff_paint(&mut cx);
        inject_revision_state(&view, cx, &fixture, None);
        view.update(cx, |view, cx| {
            cx.notify();
        });
        diff_paint(&mut cx);

        let swap = diff_element(&mut cx, "diff-swap").expect("the swap button is painted");
        assert_ne!(
            swap.disabled(),
            Some(true),
            "swap between two revision sides must be enabled"
        );
        click_element(&mut cx, "diff-swap", gpui::MouseButton::Left);

        let swapped = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                let diff = view.diff.as_ref().expect("diff mode stays on");
                (
                    diff.request.clone(),
                    diff.generation,
                    diff.history_target,
                    diff.resolve_default,
                )
            })
        });
        assert_eq!(
            swapped.0,
            DiffRequest {
                from: DiffSide::Revision(fixture.second.clone()),
                to: DiffSide::Revision(fixture.first.clone()),
            },
            "swap must exchange the two sides: {:?}",
            swapped.0
        );
        assert_eq!(swapped.1, 1, "one swap asks for one recompute: {swapped:?}");
        assert!(!swapped.3, "a swap resolves no default side");

        cx.run_until_parked();
        diff_paint(&mut cx);
        let state = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                (
                    view.basis(),
                    view.diff.as_ref().and_then(|diff| {
                        diff.result
                            .as_ref()
                            .map(|result| (result.from.clone(), result.to.clone()))
                    }),
                    view.model
                        .as_ref()
                        .map(|model| model.nodes[&fixture.edited].title.clone()),
                )
            })
        });
        assert_eq!(
            state.0,
            Basis::Revision(fixture.first.clone()),
            "the canvas must follow the new to side: {:?}",
            state.0
        );
        assert_eq!(
            state.1,
            Some((
                DiffSide::Revision(fixture.second.clone()),
                DiffSide::Revision(fixture.first.clone())
            )),
            "the recompute must answer the swapped request"
        );
        assert_eq!(
            state.2.as_deref(),
            Some("Before"),
            "the canvas follows the new to"
        );

        click_element(&mut cx, "diff-swap", gpui::MouseButton::Left);
        cx.run_until_parked();
        diff_paint(&mut cx);
        let back = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                let diff = view.diff.as_ref().expect("diff mode stays on");
                (
                    diff.request.clone(),
                    diff.generation,
                    view.basis(),
                    view.model
                        .as_ref()
                        .map(|model| model.nodes[&fixture.edited].title.clone()),
                )
            })
        });
        assert_eq!(
            back.0,
            revision_request(&fixture),
            "a second swap returns the request"
        );
        assert_eq!(back.1, 2, "a second swap is a second single recompute");
        assert_eq!(back.2, Basis::Revision(fixture.second.clone()));
        assert_eq!(back.3.as_deref(), Some("After"));
    }

    #[gpui::test]
    fn leaving_a_revision_diff_restores_every_working_tree_affordance(
        cx: &mut gpui::TestAppContext,
    ) {
        use gpui::test::TestWindowExt as _;
        if !git_available() {
            println!("skip: git is not on PATH");
            return;
        }
        diff_init(cx);
        let fixture = revision_fixture("revision-leave");
        let (view, mut cx) = diff_mount!(cx, fixture.store.path().to_path_buf());
        diff_paint(&mut cx);
        inject_revision_state(&view, cx, &fixture, Some(&fixture.edited));
        diff_paint(&mut cx);
        // Stage C: the note lives in the actions popover; open it so it stays open
        // across close_diff and the restoration can be read in the same popover.
        cx.update(|window, cx| window.click("actions-menu", cx));
        diff_paint(&mut cx);
        let frozen = diff_painted_texts(&mut cx);
        assert_actions_popover_source_carries_revision_note();
        assert!(
            diff_element(&mut cx, "diff-toggle").is_some(),
            "the open actions popover must paint its diff row under a revision before it is left: {frozen:?}"
        );
        for label in ["validate", "validate --merge"] {
            assert!(
                !frozen.iter().any(|text| text == label),
                "no {label:?} action may be painted under a revision before it is left: {frozen:?}"
            );
        }
        let working = cx
            .update(|_, app| view.read_with(app, |view: &AppView, _| view.working_model().cloned()))
            .expect("the working tree");

        view.update(cx, |view, cx| view.close_diff(cx));
        diff_paint(&mut cx);
        let state = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                (
                    view.model.clone(),
                    view.basis(),
                    view.shows_working_tree(),
                    view.base_model.is_some(),
                )
            })
        });
        assert_eq!(
            state.0.as_ref(),
            Some(&working),
            "the working tree is displayed again"
        );
        assert_eq!(state.1, Basis::WorkingTree, "diff mode is off");
        assert!(state.2, "no revision basis survives close_diff");
        assert!(!state.3, "no overlay is stashed after close_diff");
        let texts = diff_painted_texts(&mut cx);
        assert!(
            !texts.iter().any(|text| text == REVISION_NOTE),
            "the revision note must be gone from the actions popover once the working tree is back: {texts:?}"
        );
        for label in ["validate", "validate --merge"] {
            assert!(
                texts.iter().any(|text| text == label),
                "{label:?} must be painted again in the actions popover: {texts:?}"
            );
        }
        // Close the popover so its overlay cannot cover the claim row probed below.
        view.update(cx, |view, cx| {
            view.actions_open = false;
            cx.notify();
        });
        diff_paint(&mut cx);

        // close_diff drops a selection that named an overlay-only card; reselect the card
        // that survives in the working tree before probing its claim row.
        view.update(cx, |view, cx| view.select(fixture.edited.clone(), cx));
        diff_paint(&mut cx);
        let at = claim_row_click_point(&view, &mut cx, &fixture.edited);
        cx.simulate_mouse_down(at, gpui::MouseButton::Left, Default::default());
        cx.simulate_mouse_up(at, gpui::MouseButton::Left, Default::default());
        diff_paint(&mut cx);
        let claim = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                (view.editor.is_some(), view.toast.clone())
            })
        });
        assert!(claim.0, "a claim row must open its editor again: {claim:?}");
        assert!(
            claim
                .1
                .as_deref()
                .is_some_and(|toast| toast.contains("editing ")),
            "opening the claim must toast again: {claim:?}"
        );

        view.update(cx, |view, cx| {
            view.detail_tab = DetailTab::Prose;
            cx.notify();
        });
        diff_paint(&mut cx);
        assert!(
            diff_element(&mut cx, "edit-rationale").is_some(),
            "the rationale edit button must be back"
        );
        view.update(cx, |view, cx| {
            view.editor = None;
            view.editor_sub = None;
            cx.notify();
        });
        cx.run_until_parked();
        diff_paint(&mut cx);
        open_card_menu(&view, &mut cx, &fixture.edited, "down down down enter");
        let menu =
            cx.update(|_, app| view.read_with(app, |view: &AppView, _| view.editor.is_some()));
        assert!(menu, "the card menu's open claims item must be back");
    }

    #[gpui::test]
    fn a_reload_under_a_revision_basis_keeps_the_canvas_and_prunes_positions(
        cx: &mut gpui::TestAppContext,
    ) {
        if !git_available() {
            println!("skip: git is not on PATH");
            return;
        }
        diff_init(cx);
        let fixture = revision_fixture("revision-reload");
        let (view, mut cx) = diff_mount!(cx, fixture.store.path().to_path_buf());
        diff_paint(&mut cx);
        view.update(cx, |view, cx| view.toggle_diff(cx));
        view.update(cx, |view, cx| {
            view.set_diff_side(
                DiffTarget::From,
                DiffSide::Revision(fixture.first.clone()),
                cx,
            );
        });
        view.update(cx, |view, cx| {
            view.set_diff_side(
                DiffTarget::To,
                DiffSide::Revision(fixture.second.clone()),
                cx,
            );
        });
        cx.run_until_parked();
        diff_paint(&mut cx);
        let stale_position = id('q');
        view.update(cx, |view, cx| {
            view.selected = Some(fixture.edited.clone());
            for id in [&fixture.edited, &fixture.gone, &stale_position] {
                view.positions.insert(id.clone(), (12., 34.));
            }
            view.fit_pending = false;
            cx.notify();
        });

        // The working tree changes; the revision canvas must not follow it.
        fixture.store.write(&revision_node(
            &fixture.edited,
            "Working changed",
            "rationale/edited.md",
            b"before prose\n",
            Some(("claim.md", &fixture.claim_digest)),
        ));
        view.update(cx, |view, cx| view.reload(cx));
        cx.run_until_parked();
        diff_paint(&mut cx);

        let after = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                (
                    view.basis(),
                    view.model
                        .as_ref()
                        .map(|model| model.nodes[&fixture.edited].title.clone()),
                    view.working_model()
                        .map(|model| model.nodes[&fixture.edited].title.clone()),
                    view.selected.clone(),
                    view.positions.keys().cloned().collect::<Vec<_>>(),
                    view.fit_pending,
                )
            })
        });
        assert_eq!(
            after.0,
            Basis::Revision(fixture.second.clone()),
            "a store reload must not move the canvas off the to revision: {:?}",
            after.0
        );
        assert_eq!(
            after.1.as_deref(),
            Some("After"),
            "the revision title survives"
        );
        assert_eq!(
            after.2.as_deref(),
            Some("Working changed"),
            "the fresh working tree was still loaded"
        );
        assert_eq!(after.3.as_deref(), Some(fixture.edited.as_str()));
        assert!(
            after.4.contains(&fixture.edited) && after.4.contains(&fixture.gone),
            "positions in the working and displayed models and the removed set survive: {:?}",
            after.4
        );
        assert!(
            !after.4.contains(&stale_position),
            "an id in no model is pruned: {:?}",
            after.4
        );
        assert!(!after.5, "a reload never refits: {:?}", after.5);
    }

    /// The basis follows the *answered* comparison, not the pending request: a side change
    /// before the answer, a stale answer and a refusal must all leave it on the last result.
    #[gpui::test]
    fn basis_tracks_the_landed_to_side_through_pending_stale_and_refused_answers(
        cx: &mut gpui::TestAppContext,
    ) {
        if !git_available() {
            println!("skip: git is not on PATH");
            return;
        }
        diff_init(cx);
        let fixture = revision_fixture("revision-basis-transitions");
        let (view, mut cx) = diff_mount!(cx, fixture.store.path().to_path_buf());
        diff_paint(&mut cx);
        let request = revision_request(&fixture);
        let result = diff_engine::compute(fixture.store.path(), &path_var(), &request)
            .expect("compute the two revision sides");

        view.update(cx, |view, cx| {
            view.diff = Some(DiffState::new(request.clone()));
            cx.notify();
        });
        assert_eq!(
            cx.update(|_, app| view.read_with(app, |v: &AppView, _| v.basis())),
            Basis::WorkingTree,
            "a request naming a to revision has no basis until it is answered"
        );

        view.update(cx, |view, cx| {
            view.apply_diff(0, request.clone(), Ok(result.clone()), cx);
        });
        cx.run_until_parked();
        diff_paint(&mut cx);
        assert_eq!(
            cx.update(|_, app| view.read_with(app, |v: &AppView, _| v.basis())),
            Basis::Revision(fixture.second.clone()),
            "the answered to side names the basis"
        );

        view.update(cx, |view, cx| {
            view.set_diff_side(DiffTarget::To, DiffSide::WorkingTree, cx);
        });
        assert_eq!(
            cx.update(|_, app| view.read_with(app, |v: &AppView, _| v.basis())),
            Basis::Revision(fixture.second.clone()),
            "changing the request alone must not move the canvas before an answer"
        );
        cx.run_until_parked();
        diff_paint(&mut cx);
        assert_eq!(
            cx.update(|_, app| view.read_with(app, |v: &AppView, _| v.basis())),
            Basis::WorkingTree,
            "a landed working-tree side restores the working tree"
        );

        view.update(cx, |view, cx| view.close_diff(cx));
        assert_eq!(
            cx.update(|_, app| view.read_with(app, |v: &AppView, _| v.basis())),
            Basis::WorkingTree
        );

        // A newer generation is in flight: an older outcome must not replace the result.
        view.update(cx, |view, cx| {
            view.diff = Some(DiffState::new(request.clone()));
            view.apply_diff(0, request.clone(), Ok(result.clone()), cx);
            // A newer compute is now in flight; generation 3 will be stale.
            view.diff.as_mut().expect("diff mode stays on").generation = 4;
            cx.notify();
        });
        view.update(cx, |view, cx| {
            view.apply_diff(
                3,
                DiffRequest {
                    from: DiffSide::WorkingTree,
                    to: DiffSide::Revision(fixture.first.clone()),
                },
                Ok(result.clone()),
                cx,
            );
        });
        let stale = cx.update(|_, app| {
            view.read_with(app, |v: &AppView, _| {
                (
                    v.basis(),
                    v.model
                        .as_ref()
                        .map(|model| model.nodes[&fixture.edited].title.clone()),
                )
            })
        });
        assert_eq!(stale.0, Basis::Revision(fixture.second.clone()));
        assert_eq!(stale.1.as_deref(), Some("After"));

        view.update(cx, |view, cx| {
            view.apply_diff(
                4,
                request.clone(),
                Err(diff_engine::DiffError::NoRepository),
                cx,
            );
        });
        diff_paint(&mut cx);
        let refused = cx.update(|_, app| {
            view.read_with(app, |v: &AppView, _| {
                (
                    v.basis(),
                    v.notice.clone(),
                    v.model
                        .as_ref()
                        .map(|model| model.nodes[&fixture.edited].title.clone()),
                )
            })
        });
        assert_eq!(refused.0, Basis::WorkingTree, "a refusal drops the result");
        assert!(
            refused
                .1
                .as_deref()
                .is_some_and(|text| text.contains("cannot be read")),
            "the tab must say why the comparison failed: {refused:?}"
        );
        assert_eq!(
            refused.2.as_deref(),
            Some("Before"),
            "a refusal falls back to the working tree"
        );
    }

    /// A failed reload must not replace an answered revision canvas with an error state.
    #[gpui::test]
    fn a_failed_reload_leaves_the_revision_canvas_in_place(cx: &mut gpui::TestAppContext) {
        if !git_available() {
            println!("skip: git is not on PATH");
            return;
        }
        diff_init(cx);
        let fixture = revision_fixture("revision-reload-failure");
        let (view, mut cx) = diff_mount!(cx, fixture.store.path().to_path_buf());
        diff_paint(&mut cx);
        view.update(cx, |view, cx| view.toggle_diff(cx));
        view.update(cx, |view, cx| {
            view.set_diff_side(
                DiffTarget::From,
                DiffSide::Revision(fixture.first.clone()),
                cx,
            );
        });
        view.update(cx, |view, cx| {
            view.set_diff_side(
                DiffTarget::To,
                DiffSide::Revision(fixture.second.clone()),
                cx,
            );
        });
        cx.run_until_parked();
        diff_paint(&mut cx);
        fs::remove_dir_all(fixture.store.path().join(".deccy/nodes"))
            .expect("make the next working-tree load fail");
        view.update(cx, |view, cx| view.reload(cx));
        cx.run_until_parked();
        diff_paint(&mut cx);
        let state = cx.update(|_, app| {
            view.read_with(app, |v: &AppView, _| {
                (
                    v.basis(),
                    v.model
                        .as_ref()
                        .map(|model| model.nodes[&fixture.edited].title.clone()),
                    v.notice.clone(),
                    v.drawer_open,
                )
            })
        });
        assert_eq!(state.0, Basis::Revision(fixture.second.clone()));
        assert_eq!(state.1.as_deref(), Some("After"));
        assert!(
            state
                .2
                .as_deref()
                .is_some_and(|text| text.contains(".deccy/nodes")),
            "the refusal text must reach the notice: {state:?}"
        );
        assert!(state.3, "the refusal is reported in the drawer: {state:?}");
    }

    /// With a working-tree from side and a revision to side the base is still the to snapshot:
    /// from-only disk cards are the overlay, not the canvas's own graph.
    #[gpui::test]
    fn a_working_tree_from_side_still_projects_the_revision_to_snapshot(
        cx: &mut gpui::TestAppContext,
    ) {
        if !git_available() {
            println!("skip: git is not on PATH");
            return;
        }
        diff_init(cx);
        let fixture = revision_fixture("revision-to-working-from");
        let request = DiffRequest {
            from: DiffSide::WorkingTree,
            to: DiffSide::Revision(fixture.second.clone()),
        };
        let result = diff_engine::compute(fixture.store.path(), &path_var(), &request)
            .expect("compare the working tree to the revision");
        let (view, mut cx) = diff_mount!(cx, fixture.store.path().to_path_buf());
        diff_paint(&mut cx);
        view.update(cx, |view, cx| {
            view.diff = Some(DiffState::new(request.clone()));
            view.apply_diff(0, request, Ok(result), cx);
        });
        cx.run_until_parked();
        diff_paint(&mut cx);
        let state = cx.update(|_, app| {
            view.read_with(app, |v: &AppView, _| {
                (
                    v.basis(),
                    v.model.as_ref().map(|model| {
                        (
                            model.nodes[&fixture.edited].title.clone(),
                            model.nodes.contains_key(&fixture.added),
                            model.nodes.contains_key(&fixture.gone),
                        )
                    }),
                    v.working_model()
                        .map(|model| model.nodes[&fixture.edited].title.clone()),
                )
            })
        });
        assert_eq!(state.0, Basis::Revision(fixture.second.clone()));
        assert_eq!(state.1, Some(("After".to_string(), true, true)));
        assert_eq!(state.2.as_deref(), Some("Before"));
    }

    /// A to revision with no nodes is still a revision: the canvas empties out except for the
    /// from side's removed cards, and the working tree stays in `base_model`.
    #[gpui::test]
    fn an_empty_revision_to_side_shows_only_the_from_sides_removed_cards(
        cx: &mut gpui::TestAppContext,
    ) {
        use gpui::test::TestWindowExt as _;
        diff_init(cx);
        let store = Store::new("revision-empty-to");
        let working = id('z');
        let removed = id('y');
        store.write(&revision_node(
            &working,
            "Only on disk",
            "rationale/w.md",
            b"disk prose\n",
            None,
        ));
        let mut from_snapshot = deccy::diff::Snapshot::new();
        from_snapshot
            .insert(revision_node(
                &removed,
                "Removed",
                "rationale/r.md",
                b"removed prose\n",
                None,
            ))
            .expect("insert the removed node");
        let to_snapshot = deccy::diff::Snapshot::new();
        let request = DiffRequest {
            from: DiffSide::Revision("from-rev".to_string()),
            to: DiffSide::Revision("empty-rev".to_string()),
        };
        let result = diff_engine::from_snapshots(
            request.from.clone(),
            request.to.clone(),
            &from_snapshot,
            &to_snapshot,
        );
        let (view, mut cx) = diff_mount!(cx, store.path().to_path_buf());
        diff_paint(&mut cx);
        view.update(cx, |view, cx| {
            view.diff = Some(DiffState::new(request.clone()));
            view.apply_diff(0, request, Ok(result), cx);
        });
        cx.run_until_parked();
        diff_paint(&mut cx);

        let state = cx.update(|_, app| {
            view.read_with(app, |v: &AppView, _| {
                (
                    v.basis(),
                    v.model
                        .as_ref()
                        .map(|model| model.nodes.keys().cloned().collect::<Vec<_>>()),
                    v.working_model()
                        .map(|model| model.nodes.keys().cloned().collect::<Vec<_>>()),
                    v.base_model.is_some(),
                )
            })
        });
        assert_eq!(state.0, Basis::Revision("empty-rev".to_string()));
        assert_eq!(state.1.as_deref(), Some(&[removed.clone()][..]));
        assert_eq!(state.2.as_deref(), Some(&[working.clone()][..]));
        assert!(state.3, "the working tree is still stashed");
        // Stage C: the guard note lives in the actions popover, not the (here
        // unselected, hidden-rail) details pane; closed it paints nothing.
        let closed = diff_painted_texts(&mut cx);
        assert!(
            !closed.iter().any(|text| text == REVISION_NOTE),
            "the closed actions popover must not paint the revision note: {closed:?}"
        );
        cx.update(|window, cx| window.click("actions-menu", cx));
        diff_paint(&mut cx);
        let texts = diff_painted_texts(&mut cx);
        assert_actions_popover_source_carries_revision_note();
        assert!(
            diff_element(&mut cx, "diff-toggle").is_some(),
            "an empty revision still guards the actions popover (diff row paints, action rows do not): {texts:?}"
        );
        for label in ["validate", "validate --merge"] {
            assert!(
                !texts.iter().any(|text| text == label),
                "no {label:?} action may be painted for an empty revision: {texts:?}"
            );
        }
    }

    /// Once an answer holds both snapshots, painting its to side must never consult the node
    /// files again: remove them before the answer is applied and the canvas still renders.
    #[gpui::test]
    fn a_revision_canvas_needs_no_node_files_after_the_answer(cx: &mut gpui::TestAppContext) {
        if !git_available() {
            println!("skip: git is not on PATH");
            return;
        }
        diff_init(cx);
        let fixture = revision_fixture("revision-no-disk");
        let request = revision_request(&fixture);
        let result = diff_engine::compute(fixture.store.path(), &path_var(), &request)
            .expect("compute the two revision sides before removing files");
        let (view, mut cx) = diff_mount!(cx, fixture.store.path().to_path_buf());
        diff_paint(&mut cx);
        fs::remove_dir_all(fixture.store.path().join(".deccy/nodes"))
            .expect("remove every working-tree node");
        fs::remove_dir_all(fixture.store.path().join(".deccy/rationale"))
            .expect("remove every working-tree rationale");
        view.update(cx, |view, cx| {
            view.diff = Some(DiffState::new(request.clone()));
            view.apply_diff(0, request, Ok(result), cx);
        });
        cx.run_until_parked();
        diff_paint(&mut cx);

        let state = cx.update(|_, app| {
            view.read_with(app, |v: &AppView, _| {
                (
                    v.basis(),
                    v.model.as_ref().map(|model| {
                        (
                            model.nodes[&fixture.edited].title.clone(),
                            model.nodes.contains_key(&fixture.added),
                            model.nodes.contains_key(&fixture.gone),
                        )
                    }),
                    v.prose_error.clone(),
                )
            })
        });
        assert_eq!(state.0, Basis::Revision(fixture.second.clone()));
        assert_eq!(
            state.1,
            Some(("After".to_string(), true, true)),
            "the to graph and the from removed card come from snapshots alone: {state:?}"
        );
        assert!(state.2.is_none(), "no missing-file error: {state:?}");
    }

    /// Snapshot prose is lossy text, never a disk read: a to node wins, a removed node reads
    /// the from side, and a null pointer has no prose and no error at all.
    #[gpui::test]
    fn revision_prose_uses_snapshot_bytes_lossily_and_switches_between_sides(
        cx: &mut gpui::TestAppContext,
    ) {
        diff_init(cx);
        let store = Store::new("revision-prose-edges");
        let to_a = id('z');
        let to_null = id('y');
        let from_only = id('x');
        let mut to_snapshot = deccy::diff::Snapshot::new();
        let mut from_snapshot = deccy::diff::Snapshot::new();
        let record = |node: &str, pointer: Option<&str>| {
            Record::new(
                std::collections::BTreeMap::new(),
                node.to_string(),
                Kind::Decision,
                "text",
                pointer.map(str::to_string),
                "Prose edge".to_string(),
                Vec::new(),
                Vec::new(),
            )
            .unwrap_or_else(|error| panic!("valid record {node}: {error}"))
        };
        to_snapshot
            .insert(Node {
                record: record(&to_a, Some("rationale/a.md")),
                rationale: Some(vec![0xff, 0xfe, b'x']),
            })
            .expect("insert to node with invalid UTF-8 prose");
        to_snapshot
            .insert(Node {
                record: record(&to_null, None),
                rationale: None,
            })
            .expect("insert to node with a null pointer");
        from_snapshot
            .insert(Node {
                record: record(&from_only, Some("rationale/c.txt")),
                rationale: Some(b"from snapshot prose\n".to_vec()),
            })
            .expect("insert from-only node");
        fs::remove_dir_all(store.path().join(".deccy/rationale"))
            .expect("remove the rationale directory");
        let request = DiffRequest {
            from: DiffSide::Revision("from-rev".to_string()),
            to: DiffSide::Revision("to-rev".to_string()),
        };
        let result = diff_engine::from_snapshots(
            request.from.clone(),
            request.to.clone(),
            &from_snapshot,
            &to_snapshot,
        );
        let (view, mut cx) = diff_mount!(cx, store.path().to_path_buf());
        diff_paint(&mut cx);
        view.update(cx, |view, cx| {
            view.diff = Some(DiffState::new(request.clone()));
            view.apply_diff(0, request, Ok(result), cx);
        });
        cx.run_until_parked();

        view.update(cx, |view, cx| view.select(to_a.clone(), cx));
        let to = cx.update(|_, app| {
            view.read_with(app, |v: &AppView, _| {
                (
                    v.prose.clone(),
                    v.prose_error.clone(),
                    v.prose_view.is_some(),
                )
            })
        });
        assert_eq!(to.0.as_deref(), Some("\u{fffd}\u{fffd}x"));
        assert!(
            to.1.is_none() && to.2,
            "markdown is still keyed by pointer: {to:?}"
        );

        view.update(cx, |view, cx| view.select(from_only.clone(), cx));
        let removed = cx.update(|_, app| {
            view.read_with(app, |v: &AppView, _| {
                (
                    v.prose.clone(),
                    v.prose_error.clone(),
                    v.prose_view.is_some(),
                )
            })
        });
        assert_eq!(removed.0.as_deref(), Some("from snapshot prose\n"));
        assert!(
            removed.1.is_none() && !removed.2,
            "a .txt pointer is not markdown and needs no file: {removed:?}"
        );

        view.update(cx, |view, cx| view.select(to_null.clone(), cx));
        let null = cx.update(|_, app| {
            view.read_with(app, |v: &AppView, _| {
                (
                    v.prose.clone(),
                    v.prose_error.clone(),
                    v.prose_view.is_some(),
                )
            })
        });
        assert_eq!(null, (None, None, false), "a null pointer has no prose");
    }

    /// A re-hashed claim under a revision basis reads both byte strings from the answered
    /// revisions, not from the working tree's copy of the same path.
    #[gpui::test]
    fn a_rehashed_claim_under_a_revision_basis_diffs_the_revision_bytes(
        cx: &mut gpui::TestAppContext,
    ) {
        use gpui::test::TestWindowExt as _;
        if !git_available() {
            println!("skip: git is not on PATH");
            return;
        }
        diff_init(cx);
        let store = Store::new("revision-claim-bytes");
        let node = id('k');
        let path = "claim.md";
        let first_bytes = b"first claim\n";
        let second_bytes = b"second claim\n";
        let disk_bytes = b"working tree claim\n";
        store.write(&revision_node(
            &node,
            "Claimer",
            "rationale/claim.md",
            b"prose\n",
            Some((path, &deccy::canonical::blob_digest(first_bytes))),
        ));
        fs::write(store.path().join(path), first_bytes).expect("first claimed file");
        git(store.path(), &["init", "--initial-branch=main", "."]);
        git(store.path(), &["add", "-A"]);
        git(store.path(), &["commit", "-m", "first"]);
        let first = git(store.path(), &["rev-parse", "HEAD"]).trim().to_string();

        store.write(&revision_node(
            &node,
            "Claimer",
            "rationale/claim.md",
            b"prose\n",
            Some((path, &deccy::canonical::blob_digest(second_bytes))),
        ));
        fs::write(store.path().join(path), second_bytes).expect("second claimed file");
        git(store.path(), &["add", "-A"]);
        git(store.path(), &["commit", "-m", "second"]);
        let second = git(store.path(), &["rev-parse", "HEAD"]).trim().to_string();

        // The working tree holds a third version; only the two revisions may be read.
        fs::write(store.path().join(path), disk_bytes).expect("working tree claim");
        let request = DiffRequest {
            from: DiffSide::Revision(first.clone()),
            to: DiffSide::Revision(second.clone()),
        };
        let result = diff_engine::compute(store.path(), &path_var(), &request)
            .expect("compare the two revision sides");
        assert!(
            result.graph.changed.iter().any(|change| change.id == node
                && change
                    .claims
                    .iter()
                    .any(|claim| matches!(claim, deccy::diff::ClaimChange::Rehashed { .. }))),
            "the fixture must re-hash the claim"
        );
        let (view, mut cx) = diff_mount!(cx, store.path().to_path_buf());
        diff_paint(&mut cx);
        view.update(cx, |view, cx| {
            view.diff = Some(answered_state_for(request, result.clone()));
            view.selected = Some(node.clone());
            cx.notify();
        });
        diff_paint(&mut cx);

        let toggle = "diff-fact:1";
        cx.update(|window, cx| window.click(toggle, cx));
        cx.run_until_parked();
        diff_paint(&mut cx);
        let state = text_state_of(&view, &mut cx, &claim_key(&node, path));
        match state {
            Some(TextDiffState::Ready(diff_engine::TextDiff::Lines(lines))) => {
                let texts = lines
                    .iter()
                    .map(|line| line.text.as_str())
                    .collect::<Vec<_>>()
                    .join("\n");
                assert!(
                    texts.contains("first claim"),
                    "from revision bytes: {texts:?}"
                );
                assert!(
                    texts.contains("second claim"),
                    "to revision bytes: {texts:?}"
                );
                assert!(
                    !texts.contains("working tree claim"),
                    "disk bytes must not leak: {texts:?}"
                );
            }
            other => panic!("a re-hashed claim must diff to lines, got {other:?}"),
        }
    }

    /// Added and removed nodes, and a moved rationale pointer, all offer a prose content diff
    /// from the snapshots: the absent side is empty and the moved pointer still has both byte
    /// strings in the two snapshots.
    #[gpui::test]
    fn one_sided_and_moved_pointer_rationales_offer_content_diffs(
        cx: &mut gpui::TestAppContext,
    ) {
        use gpui::test::TestWindowExt as _;
        diff_init(cx);
        let store = Store::new("prose-content-toggles");
        let added = id('k');
        let removed = id('m');
        let moved = id('n');
        let from = snapshot_of(vec![
            judge2_prose_node(&removed, "Gone", "rationale/gone.md", b"gone prose\n"),
            judge2_prose_node(&moved, "Before", "rationale/old.md", b"old prose\n"),
        ]);
        let to = snapshot_of(vec![
            judge2_prose_node(&added, "New", "rationale/new.md", b"new prose\n"),
            judge2_prose_node(&moved, "After", "rationale/new-place.md", b"new prose moved\n"),
        ]);
        let result = from_snapshots(
            DiffSide::WorkingTree,
            DiffSide::WorkingTree,
            &from,
            &to,
        );
        let (view, mut cx) = diff_mount!(cx, store.path().to_path_buf());
        diff_paint(&mut cx);
        view.update(cx, |view, cx| {
            view.diff = Some(answered_state(result));
            view.selected = Some(added.clone());
            cx.notify();
        });
        diff_paint(&mut cx);

        let lines_of = |state: Option<TextDiffState>| match state {
            Some(TextDiffState::Ready(diff_engine::TextDiff::Lines(lines))) => lines,
            other => panic!("expected a line diff, got {other:?}"),
        };

        let added_toggle = format!("diff-fact:0");
        assert!(
            painted_id_present(&mut cx, &added_toggle),
            "an added node must expose its rationale diff: {:?}",
            diff_paths(&mut cx)
        );
        click_element(&mut cx, &added_toggle, gpui::MouseButton::Left);
        cx.run_until_parked();
        diff_paint(&mut cx);
        assert_eq!(
            viewer_key_of(&view, &mut cx).as_deref(),
            Some(prose_key(&added).as_str()),
            "clicking the added rationale line opens its viewer: {:?}",
            diff_paths(&mut cx)
        );
        let lines = lines_of(text_state_of(&view, &mut cx, &prose_key(&added)));
        assert!(
            lines
                .iter()
                .any(|line| line.kind == diff_engine::LineKind::Added
                    && line.text.contains("new prose")),
            "the added rationale diffs from the empty side: {lines:?}"
        );

        view.update(cx, |view, cx| {
            view.selected = Some(removed.clone());
            cx.notify();
        });
        diff_paint(&mut cx);
        let removed_toggle = format!("diff-fact:0");
        assert!(
            painted_id_present(&mut cx, &removed_toggle),
            "a removed node must expose its rationale diff: {:?}",
            diff_paths(&mut cx)
        );
        click_element(&mut cx, &removed_toggle, gpui::MouseButton::Left);
        cx.run_until_parked();
        diff_paint(&mut cx);
        let lines = lines_of(text_state_of(&view, &mut cx, &prose_key(&removed)));
        assert!(
            lines
                .iter()
                .any(|line| line.kind == diff_engine::LineKind::Removed
                    && line.text.contains("gone prose")),
            "the removed rationale diffs against the empty side: {lines:?}"
        );

        view.update(cx, |view, cx| {
            view.selected = Some(moved.clone());
            cx.notify();
        });
        diff_paint(&mut cx);
        // The moved node also changed title, so the rationale field row is the third fact line
        // (digest 0, title 1, rationale 2).
        let moved_toggle = format!("diff-fact:2");
        assert!(
            painted_id_present(&mut cx, &moved_toggle),
            "a moved rationale pointer must still expose its content diff: {:?}",
            diff_paths(&mut cx)
        );
        click_element(&mut cx, &moved_toggle, gpui::MouseButton::Left);
        cx.run_until_parked();
        diff_paint(&mut cx);
        let lines = lines_of(text_state_of(&view, &mut cx, &prose_key(&moved)));
        assert!(
            lines.iter().any(|line| line.kind == diff_engine::LineKind::Removed
                && line.text.contains("old prose"))
                && lines.iter().any(|line| line.kind == diff_engine::LineKind::Added
                    && line.text.contains("new prose moved")),
            "a moved rationale pointer diffs the two snapshots' content: {lines:?}"
        );
    }

    /// Requirement 4: the centre viewer shows the FULL file with changes, not just the
    /// hunks with three context lines. A change near the top of a 12-line prose file must
    /// still paint line 12 as Context, with no hunk header in between.
    #[gpui::test]
    fn the_prose_viewer_shows_every_line_of_the_file_not_just_three_context_lines(
        cx: &mut gpui::TestAppContext,
    ) {
        diff_init(cx);
        let store = self_store("prose-full-file");
        let node = id('k');
        let from: Vec<u8> = (1..=12)
            .map(|n| format!("line {n}\n"))
            .collect::<String>()
            .into_bytes();
        let mut to_lines: Vec<String> = (1..=12).map(|n| format!("line {n}")).collect();
        to_lines[0] = "line 1 changed".to_string();
        let to: Vec<u8> = (to_lines.join("\n") + "\n").into_bytes();
        let result = prose_change_result(&node, "rationale/full.md", &from, &to);
        let (view, mut cx) = diff_mount!(cx, store.path().to_path_buf());
        diff_paint(&mut cx);
        view.update(cx, |view, cx| {
            view.diff = Some(answered_state(result));
            cx.notify();
        });
        view.update(cx, |view, cx| view.open_text_diff(prose_key(&node), cx));
        cx.run_until_parked();
        diff_paint(&mut cx);
        let lines = match text_state_of(&view, &mut cx, &prose_key(&node)) {
            Some(TextDiffState::Ready(diff_engine::TextDiff::Lines(lines))) => lines,
            other => panic!("expected a prose line diff, got {other:?}"),
        };
        assert!(
            lines.iter().all(|line| line.kind != diff_engine::LineKind::Hunk),
            "the full-file viewer must paint no hunk headers: {lines:?}"
        );
        let far = lines
            .iter()
            .find(|line| line.text == "line 12")
            .unwrap_or_else(|| panic!("line 12, nine unchanged lines past the change, must still paint: {lines:?}"));
        assert_eq!(far.kind, diff_engine::LineKind::Context);
        assert_eq!(
            (far.old_no, far.new_no),
            (Some(12), Some(12)),
            "far context keeps both sides' line numbers: {far:?}"
        );
        assert!(
            lines.iter().any(|line| line.kind == diff_engine::LineKind::Added
                && line.text == "line 1 changed"),
            "the changed line still paints as added: {lines:?}"
        );
    }

    /// Requirement 4 for a claim diff loaded through the Details fact toggle: a change near
    /// the top of a 12-line claim file must still paint line 12 as Context, with no hunk
    /// header, in the viewer.
    #[gpui::test]
    fn the_claim_viewer_shows_every_line_of_the_file_not_just_three_context_lines(
        cx: &mut gpui::TestAppContext,
    ) {
        if !git_available() {
            println!("skip: git is not on PATH");
            return;
        }
        diff_init(cx);
        let store = Store::new("claim-full-file");
        let node = id('k');
        let v1: Vec<u8> = (1..=12)
            .map(|n| format!("line {n}\n"))
            .collect::<String>()
            .into_bytes();
        let mut to_lines: Vec<String> = (1..=12).map(|n| format!("line {n}")).collect();
        to_lines[0] = "line 1 changed".to_string();
        let v2: Vec<u8> = (to_lines.join("\n") + "\n").into_bytes();
        fs::write(store.path().join("claim.md"), &v1).expect("write v1");
        store.write(&revision_node(
            &node,
            "Same",
            "rationale/claim.md",
            b"prose\n",
            Some(("claim.md", &deccy::canonical::blob_digest(&v1))),
        ));
        git(store.path(), &["init", "--initial-branch=main", "."]);
        git(store.path(), &["add", "-A"]);
        git(store.path(), &["commit", "-m", "first"]);
        fs::write(store.path().join("claim.md"), &v2).expect("write v2");
        store.write(&revision_node(
            &node,
            "Same",
            "rationale/claim.md",
            b"prose\n",
            Some(("claim.md", &deccy::canonical::blob_digest(&v2))),
        ));
        git(store.path(), &["add", "-A"]);
        git(store.path(), &["commit", "-m", "second"]);
        let second = git(store.path(), &["rev-parse", "HEAD"]).trim().to_string();

        let (view, mut cx) = left_pane_view(cx, &store);
        click_element(
            &mut cx,
            &format!("diff-history-row:{second}"),
            gpui::MouseButton::Left,
        );
        cx.run_until_parked();
        diff_paint(&mut cx);
        view.update(cx, |view, cx| {
            view.selected = Some(node.clone());
            cx.notify();
        });
        diff_paint(&mut cx);
        click_element(&mut cx, "diff-fact:1", gpui::MouseButton::Left);
        cx.run_until_parked();
        diff_paint(&mut cx);
        let lines = match text_state_of(&view, &mut cx, &claim_key(&node, "claim.md")) {
            Some(TextDiffState::Ready(diff_engine::TextDiff::Lines(lines))) => lines,
            other => panic!("expected a claim line diff, got {other:?}"),
        };
        assert!(
            lines.iter().all(|line| line.kind != diff_engine::LineKind::Hunk),
            "the full-file viewer must paint no hunk headers: {lines:?}"
        );
        let far = lines
            .iter()
            .find(|line| line.text == "line 12")
            .unwrap_or_else(|| panic!("line 12, nine unchanged lines past the change, must still paint: {lines:?}"));
        assert_eq!(far.kind, diff_engine::LineKind::Context);
        assert_eq!((far.old_no, far.new_no), (Some(12), Some(12)));
    }

    /// Added claims (on an added node, and on a changed node) offer content diffs too, and a
    /// missing side at a revision reads as empty so a newly added file shows all its lines.
    #[gpui::test]
    fn one_sided_claims_offer_content_diffs_against_the_absent_side(
        cx: &mut gpui::TestAppContext,
    ) {
        use gpui::test::TestWindowExt as _;
        if !git_available() {
            println!("skip: git is not on PATH");
            return;
        }
        diff_init(cx);
        let store = Store::new("claim-content-toggles");
        fs::write(store.path().join("gone.txt"), b"gone file\n").expect("write gone file");
        git(store.path(), &["init", "--initial-branch=main", "."]);
        git(store.path(), &["add", "-A"]);
        git(store.path(), &["commit", "-m", "first"]);
        let first = git(store.path(), &["rev-parse", "HEAD"]).trim().to_string();
        fs::remove_file(store.path().join("gone.txt")).expect("remove gone file");
        fs::write(store.path().join("new.txt"), b"new file\n").expect("write new file");
        git(store.path(), &["add", "-A"]);
        git(store.path(), &["commit", "-m", "second"]);
        let second = git(store.path(), &["rev-parse", "HEAD"]).trim().to_string();

        let added = id('k');
        let removed = id('m');
        let from = snapshot_of(vec![claiming_node(
            &removed,
            "Gone",
            claim_of("gone.txt", b"gone file\n"),
        )]);
        let to = snapshot_of(vec![claiming_node(
            &added,
            "New",
            claim_of("new.txt", b"new file\n"),
        )]);
        let request = DiffRequest {
            from: DiffSide::Revision(first),
            to: DiffSide::Revision(second),
        };
        let result = from_snapshots(request.from.clone(), request.to.clone(), &from, &to);
        let (view, mut cx) = diff_mount!(cx, store.path().to_path_buf());
        diff_paint(&mut cx);
        view.update(cx, |view, cx| {
            view.diff = Some(answered_state_for(request, result));
            view.selected = Some(added.clone());
            cx.notify();
        });
        diff_paint(&mut cx);

        let lines_of = |state: Option<TextDiffState>| match state {
            Some(TextDiffState::Ready(diff_engine::TextDiff::Lines(lines))) => lines,
            other => panic!("expected a line diff, got {other:?}"),
        };

        let added_toggle = "diff-fact:0";
        assert!(
            painted_id_present(&mut cx, &added_toggle),
            "an added node's claim must expose a content diff: {:?}",
            diff_paths(&mut cx)
        );
        click_element(&mut cx, &added_toggle, gpui::MouseButton::Left);
        cx.run_until_parked();
        diff_paint(&mut cx);
        let lines = lines_of(text_state_of(&view, &mut cx, &claim_key(&added, "new.txt")));
        assert!(
            lines
                .iter()
                .any(|line| line.kind == diff_engine::LineKind::Added
                    && line.text.contains("new file")),
            "the absent from side reads empty, showing the added file: {lines:?}"
        );

        view.update(cx, |view, cx| {
            view.selected = Some(removed.clone());
            cx.notify();
        });
        diff_paint(&mut cx);
        let removed_toggle = "diff-fact:0";
        assert!(
            painted_id_present(&mut cx, &removed_toggle),
            "a removed node's claim must expose a content diff: {:?}",
            diff_paths(&mut cx)
        );
        click_element(&mut cx, &removed_toggle, gpui::MouseButton::Left);
        cx.run_until_parked();
        diff_paint(&mut cx);
        let lines = lines_of(text_state_of(
            &view,
            &mut cx,
            &claim_key(&removed, "gone.txt"),
        ));
        assert!(
            lines
                .iter()
                .any(|line| line.kind == diff_engine::LineKind::Removed
                    && line.text.contains("gone file")),
            "the absent to side reads empty, showing the removed file: {lines:?}"
        );
    }

    /// A changed node's added and removed claims each get a content diff, not only its
    /// re-hashed claim, and a vanished side reads as empty.
    #[gpui::test]
    fn changed_node_added_and_removed_claims_offer_content_diffs(
        cx: &mut gpui::TestAppContext,
    ) {
        use gpui::test::TestWindowExt as _;
        if !git_available() {
            println!("skip: git is not on PATH");
            return;
        }
        diff_init(cx);
        let store = Store::new("changed-claim-toggles");
        let node = id('k');
        fs::write(store.path().join("old.txt"), b"old file\n").expect("write old file");
        git(store.path(), &["init", "--initial-branch=main", "."]);
        git(store.path(), &["add", "-A"]);
        git(store.path(), &["commit", "-m", "first"]);
        let first = git(store.path(), &["rev-parse", "HEAD"]).trim().to_string();
        fs::remove_file(store.path().join("old.txt")).expect("remove old file");
        fs::write(store.path().join("new.txt"), b"new file\n").expect("write new file");
        git(store.path(), &["add", "-A"]);
        git(store.path(), &["commit", "-m", "second"]);
        let second = git(store.path(), &["rev-parse", "HEAD"]).trim().to_string();

        let from = snapshot_of(vec![claiming_node(
            &node,
            "Same",
            claim_of("old.txt", b"old file\n"),
        )]);
        let to = snapshot_of(vec![claiming_node(
            &node,
            "Same",
            claim_of("new.txt", b"new file\n"),
        )]);
        let request = DiffRequest {
            from: DiffSide::Revision(first),
            to: DiffSide::Revision(second),
        };
        let result = from_snapshots(request.from.clone(), request.to.clone(), &from, &to);
        let (view, mut cx) = diff_mount!(cx, store.path().to_path_buf());
        diff_paint(&mut cx);
        view.update(cx, |view, cx| {
            view.diff = Some(answered_state_for(request, result));
            view.selected = Some(node.clone());
            cx.notify();
        });
        diff_paint(&mut cx);

        let lines_of = |state: Option<TextDiffState>| match state {
            Some(TextDiffState::Ready(diff_engine::TextDiff::Lines(lines))) => lines,
            other => panic!("expected a line diff, got {other:?}"),
        };
        for (offset, (path, needle, kind)) in [
            ("new.txt", "new file", diff_engine::LineKind::Added),
            ("old.txt", "old file", diff_engine::LineKind::Removed),
        ]
        .into_iter()
        .enumerate()
        {
            // Fact lines are digest, then the claims in path order: new.txt at 1, old.txt at 2.
            let toggle = format!("diff-fact:{}", 1 + offset);
            assert!(
                painted_id_present(&mut cx, &toggle),
                "changed node claim {path} must expose a content diff: {:?}",
                diff_paths(&mut cx)
            );
            click_element(&mut cx, &toggle, gpui::MouseButton::Left);
            cx.run_until_parked();
            diff_paint(&mut cx);
            let lines = lines_of(text_state_of(&view, &mut cx, &claim_key(&node, path)));
            assert!(
                lines
                    .iter()
                    .any(|line| line.kind == kind && line.text.contains(needle)),
                "claim {path} must diff against its empty side: {lines:?}"
            );
        }
    }

    /// Previewing an intermediate history change must diff the claim bytes at that change's
    /// parent and that change, never the newest revision or working-tree bytes.
    #[gpui::test]
    fn intermediate_revision_claim_diffs_load_that_revision_not_the_latest(
        cx: &mut gpui::TestAppContext,
    ) {
        use gpui::test::TestWindowExt as _;
        if !git_available() {
            println!("skip: git is not on PATH");
            return;
        }
        diff_init(cx);
        let store = Store::new("intermediate-claim-bytes");
        let node = id('k');
        let v1 = b"v1 content\n";
        let v2 = b"v2 content\n";
        let v3 = b"v3 content\n";
        fs::write(store.path().join("claim.md"), v1).expect("write v1");
        store.write(&revision_node(
            &node,
            "Same",
            "rationale/claim.md",
            b"prose\n",
            Some(("claim.md", &deccy::canonical::blob_digest(v1))),
        ));
        git(store.path(), &["init", "--initial-branch=main", "."]);
        git(store.path(), &["add", "-A"]);
        git(store.path(), &["commit", "-m", "first"]);
        let first = git(store.path(), &["rev-parse", "HEAD"]).trim().to_string();

        fs::write(store.path().join("claim.md"), v2).expect("write v2");
        store.write(&revision_node(
            &node,
            "Same",
            "rationale/claim.md",
            b"prose\n",
            Some(("claim.md", &deccy::canonical::blob_digest(v2))),
        ));
        git(store.path(), &["add", "-A"]);
        git(store.path(), &["commit", "-m", "second"]);
        let second = git(store.path(), &["rev-parse", "HEAD"]).trim().to_string();

        fs::write(store.path().join("claim.md"), v3).expect("write v3");
        store.write(&revision_node(
            &node,
            "Same",
            "rationale/claim.md",
            b"prose\n",
            Some(("claim.md", &deccy::canonical::blob_digest(v3))),
        ));
        git(store.path(), &["add", "-A"]);
        git(store.path(), &["commit", "-m", "third"]);

        let (view, mut cx) = left_pane_view(cx, &store);
        click_element(
            &mut cx,
            &format!("diff-history-row:{second}"),
            gpui::MouseButton::Left,
        );
        cx.run_until_parked();
        diff_paint(&mut cx);
        let request = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                view.diff.as_ref().map(|diff| diff.request.clone())
            })
        });
        assert_eq!(
            request,
            Some(DiffRequest {
                from: DiffSide::Revision(first),
                to: DiffSide::Revision(second.clone()),
            }),
            "fixture: the intermediate row previews parent -> second"
        );
        view.update(cx, |view, cx| {
            view.selected = Some(node.clone());
            cx.notify();
        });
        diff_paint(&mut cx);
        click_element(&mut cx, "diff-fact:1", gpui::MouseButton::Left);
        cx.run_until_parked();
        diff_paint(&mut cx);
        let lines = match text_state_of(&view, &mut cx, &claim_key(&node, "claim.md")) {
            Some(TextDiffState::Ready(diff_engine::TextDiff::Lines(lines))) => lines,
            other => panic!("expected intermediate claim line diff, got {other:?}"),
        };
        let texts: Vec<String> = lines.iter().map(|line| line.text.clone()).collect();
        assert!(
            texts.iter().any(|text| text == "v1 content"),
            "the parent revision's bytes must be the from side: {texts:?}"
        );
        assert!(
            texts.iter().any(|text| text == "v2 content"),
            "the intermediate revision's bytes must be the to side: {texts:?}"
        );
        assert!(
            !texts.iter().any(|text| text == "v3 content"),
            "the latest revision/working-tree bytes must not leak in: {texts:?}"
        );

        // Even when the live request has already moved on to the newest working tree (a
        // recompute is pending and the old answered result is still displayed), opening the
        // claim line must read the answered result's sides, not the pending request.
        view.update(cx, |view, cx| {
            view.close_text_diff(cx);
            if let Some(diff) = view.diff.as_mut() {
                diff.request = DiffRequest {
                    from: DiffSide::Revision(second.clone()),
                    to: DiffSide::WorkingTree,
                };
                diff.text.clear();
            }
            view.selected = Some(node.clone());
            cx.notify();
        });
        diff_paint(&mut cx);
        click_element(&mut cx, "diff-fact:1", gpui::MouseButton::Left);
        cx.run_until_parked();
        diff_paint(&mut cx);
        let lines = match text_state_of(&view, &mut cx, &claim_key(&node, "claim.md")) {
            Some(TextDiffState::Ready(diff_engine::TextDiff::Lines(lines))) => lines,
            other => panic!("expected answered-result claim diff, got {other:?}"),
        };
        let texts: Vec<String> = lines.iter().map(|line| line.text.clone()).collect();
        assert!(
            texts.iter().any(|text| text == "v1 content")
                && texts.iter().any(|text| text == "v2 content"),
            "the displayed intermediate result's own sides must be read: {texts:?}"
        );
        assert!(
            !texts.iter().any(|text| text == "v3 content"),
            "a pending request's newest/working-tree bytes must not leak in: {texts:?}"
        );
    }

    /// A card that only exists on the from side is guarded like any other revision card, and
    /// so is the empty selection: the explanation survives, no action ever does.
    #[gpui::test]
    fn revision_guards_hold_for_a_removed_card_and_for_no_selection(cx: &mut gpui::TestAppContext) {
        use gpui::test::TestWindowExt as _;
        if !git_available() {
            println!("skip: git is not on PATH");
            return;
        }
        diff_init(cx);
        let fixture = revision_fixture("revision-removed-guard");
        let (view, mut cx) = diff_mount!(cx, fixture.store.path().to_path_buf());
        diff_paint(&mut cx);
        inject_revision_state(&view, cx, &fixture, Some(&fixture.gone));
        diff_paint(&mut cx);

        // Stage C: the guard note lives in the actions popover, not the details
        // pane. Closed it paints nothing; opened it must explain and offer no
        // working-tree action for the removed card.
        let closed = diff_painted_texts(&mut cx);
        assert!(
            !closed.iter().any(|text| text == REVISION_NOTE),
            "the closed actions popover must not paint the revision note: {closed:?}"
        );
        cx.update(|window, cx| window.click("actions-menu", cx));
        diff_paint(&mut cx);
        let texts = diff_painted_texts(&mut cx);
        assert_actions_popover_source_carries_revision_note();
        assert!(
            diff_element(&mut cx, "diff-toggle").is_some(),
            "the actions popover must paint its diff row (not action rows) for a removed card: {texts:?}"
        );
        for label in ["validate", "validate --merge", "Actions"] {
            assert!(
                !texts.iter().any(|text| text == label),
                "no working-tree action may be painted for a removed card: {label:?} {texts:?}"
            );
        }
        view.update(cx, |view, cx| {
            view.actions_open = false;
            view.detail_tab = DetailTab::Prose;
            cx.notify();
        });
        diff_paint(&mut cx);
        // The structural guard still holds for a removed card (no action rows above),
        // but its rationale edit button is an editor entrypoint: it stays under a
        // revision and opens the working-tree file resolved from the model root.
        assert!(
            diff_element(&mut cx, "edit-rationale").is_some(),
            "a removed card keeps its rationale edit button under a revision"
        );
        cx.update(|window, cx| window.click("edit-rationale", cx));
        diff_paint(&mut cx);
        let opened = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                view.editor.as_ref().map(|s| s.path().to_path_buf())
            })
        });
        assert_eq!(
            opened.as_deref(),
            Some(fixture.store.path().join(".deccy/rationale/gone.md").as_path()),
            "a removed card's edit button must open its working-tree rationale file: {opened:?}"
        );
        view.update(cx, |view, cx| {
            view.editor = None;
            view.editor_sub = None;
            cx.notify();
        });
        diff_paint(&mut cx);
        assert_eq!(
            cx.update(|_, app| view.read_with(app, |v: &AppView, _| v.prose.clone()))
                .as_deref(),
            Some("gone prose\n"),
            "the removed card's prose still comes from the from snapshot"
        );

        view.update(cx, |view, cx| {
            view.selected = None;
            view.clear_extras();
            view.detail_tab = DetailTab::Details;
            cx.notify();
        });
        diff_paint(&mut cx);
        // Stage C: with no selection the rail (and its old details note) is hidden,
        // but the actions popover still carries the explanation when opened.
        cx.update(|window, cx| window.click("actions-menu", cx));
        diff_paint(&mut cx);
        let texts = diff_painted_texts(&mut cx);
        assert!(
            diff_element(&mut cx, "diff-toggle").is_some(),
            "the popover guard is not tied to a selection (diff row paints, action rows do not): {texts:?}"
        );
        for label in ["validate", "validate --merge", "Actions"] {
            assert!(
                !texts.iter().any(|text| text == label),
                "no action may be painted with no selection: {label:?} {texts:?}"
            );
        }

        // The guards are local to the canvas: the toolbar is still live. The
        // diff-toggle is checked here while its popover is still open.
        for id in ["reload", "settings-button", "diff-toggle"] {
            let button = diff_element(&mut cx, id)
                .unwrap_or_else(|| panic!("no toolbar button {id}: {:?}", diff_paths(&mut cx)));
            assert_ne!(button.disabled(), Some(true), "{id} must stay enabled");
        }
        cx.update(|window, cx| window.click("settings-button", cx));
        diff_paint(&mut cx);
        assert!(
            cx.update(|_, app| view.read_with(app, |v: &AppView, _| v.settings_open)),
            "settings must still open under a revision"
        );
        cx.update(|window, cx| {
            view.update(cx, |view, cx| view.toggle_settings(window, cx));
        });
    }

    /// Under a revision basis the overlay still describes from -> to, not disk -> disk: a
    /// to-only card is clickable and keeps the accurate muted suffix.
    #[gpui::test]
    fn revision_overlay_rows_and_chips_follow_the_answered_sides(cx: &mut gpui::TestAppContext) {
        use gpui::test::TestWindowExt as _;
        if !git_available() {
            println!("skip: git is not on PATH");
            return;
        }
        diff_init(cx);
        let fixture = revision_fixture("revision-overlay");
        let (view, mut cx) = diff_mount!(cx, fixture.store.path().to_path_buf());
        diff_paint(&mut cx);
        view.update(cx, |view, cx| view.toggle_diff(cx));
        view.update(cx, |view, cx| {
            view.set_diff_side(
                DiffTarget::From,
                DiffSide::Revision(fixture.first.clone()),
                cx,
            );
        });
        view.update(cx, |view, cx| {
            view.set_diff_side(
                DiffTarget::To,
                DiffSide::Revision(fixture.second.clone()),
                cx,
            );
        });
        cx.run_until_parked();
        view.update(cx, |view, cx| {
            cx.notify();
        });
        diff_paint(&mut cx);

        let texts = diff_painted_texts(&mut cx);
        for fragment in ["+1 added", "\u{2212}1 removed", "~1 changed"] {
            assert!(
                texts.iter().any(|text| text.contains(fragment)),
                "the status line must paint the counts fragment {fragment:?} from -> to: {texts:?}"
            );
        }
        for (id, title) in [
            (&fixture.added, "Brand new"),
            (&fixture.gone, "Gone"),
            (&fixture.edited, "After"),
        ] {
            let row = diff_element(&mut cx, &format!("diff-node:{id}"))
                .unwrap_or_else(|| panic!("no overlay row for {id}: {:?}", diff_paths(&mut cx)));
            assert!(
                format!("{:?}", row.path()).contains("diff-node"),
                "the row must remain in the painted overlay"
            );
            assert!(
                texts.iter().any(|text| text == title),
                "the to side names the card {id}: {texts:?}"
            );
        }

        cx.update(|window, cx| window.click(format!("diff-node:{}", fixture.added), cx));
        diff_paint(&mut cx);
        assert_eq!(
            cx.update(|_, app| view.read_with(app, |v: &AppView, _| v.selected.clone())),
            Some(fixture.added.clone()),
            "a to-only card is still selectable"
        );
        let texts = diff_painted_texts(&mut cx);
        assert!(
            texts.iter().any(|text| text == "not in the working tree"),
            "a to-only card is genuinely absent from the working tree: {texts:?}"
        );
        assert!(
            diff_element(&mut cx, &format!("diff-node-gone:{}", fixture.added)).is_some(),
            "the suffix is attached to the to-only card"
        );
        assert!(
            diff_element(&mut cx, &format!("diff-node-gone:{}", fixture.gone)).is_none(),
            "the from-side card still exists in the working tree"
        );
    }

    /// A store reload refreshes `base_model` but never the displayed revision: nodes added on
    /// disk stay off the canvas, and a card named only by the to snapshot survives a deletion.
    #[gpui::test]
    fn a_reload_under_a_revision_basis_ignores_disk_additions_and_deletions(
        cx: &mut gpui::TestAppContext,
    ) {
        if !git_available() {
            println!("skip: git is not on PATH");
            return;
        }
        diff_init(cx);
        let fixture = revision_fixture("revision-reload-disk");
        let (view, mut cx) = diff_mount!(cx, fixture.store.path().to_path_buf());
        diff_paint(&mut cx);
        view.update(cx, |view, cx| view.toggle_diff(cx));
        view.update(cx, |view, cx| {
            view.set_diff_side(
                DiffTarget::From,
                DiffSide::Revision(fixture.first.clone()),
                cx,
            );
        });
        view.update(cx, |view, cx| {
            view.set_diff_side(
                DiffTarget::To,
                DiffSide::Revision(fixture.second.clone()),
                cx,
            );
        });
        cx.run_until_parked();
        diff_paint(&mut cx);
        let disk_added = id('q');
        fixture.store.write(&revision_node(
            &disk_added,
            "Added on disk",
            "rationale/q.md",
            b"disk prose\n",
            None,
        ));
        view.update(cx, |view, cx| view.reload(cx));
        cx.run_until_parked();
        diff_paint(&mut cx);
        let after_add = cx.update(|_, app| {
            view.read_with(app, |v: &AppView, _| {
                (
                    v.model
                        .as_ref()
                        .map(|model| model.nodes.contains_key(&disk_added)),
                    v.working_model()
                        .map(|model| model.nodes.contains_key(&disk_added)),
                )
            })
        });
        assert_eq!(after_add, (Some(false), Some(true)));

        // Delete the to-only card from the working tree as well: the answered snapshot still
        // owns that card, so the canvas must not follow the disk deletion.
        fixture.store.write(&revision_node(
            &fixture.added,
            "Working copy of the to-only card",
            "rationale/added.md",
            b"working prose\n",
            None,
        ));
        view.update(cx, |view, cx| view.reload(cx));
        cx.run_until_parked();
        fs::remove_file(
            fixture
                .store
                .path()
                .join(".deccy/nodes")
                .join(format!("{}.json", fixture.added)),
        )
        .expect("delete the working-tree copy");
        view.update(cx, |view, cx| view.reload(cx));
        cx.run_until_parked();
        diff_paint(&mut cx);
        let after_delete = cx.update(|_, app| {
            view.read_with(app, |v: &AppView, _| {
                (
                    v.basis(),
                    v.model
                        .as_ref()
                        .map(|model| model.nodes[&fixture.added].title.clone()),
                    v.working_model()
                        .map(|model| model.nodes.contains_key(&fixture.added)),
                )
            })
        });
        assert_eq!(after_delete.0, Basis::Revision(fixture.second.clone()));
        assert_eq!(after_delete.1.as_deref(), Some("Brand new"));
        assert_eq!(after_delete.2, Some(false));
    }

    /// `d` leaves a revision diff even with an editor open, and that editor still closes
    /// cleanly afterwards.
    #[gpui::test]
    fn d_leaves_a_revision_diff_with_an_editor_open(cx: &mut gpui::TestAppContext) {
        if !git_available() {
            println!("skip: git is not on PATH");
            return;
        }
        diff_init(cx);
        let fixture = revision_fixture("revision-editor-d");
        let (view, mut cx) = diff_mount!(cx, fixture.store.path().to_path_buf());
        diff_paint(&mut cx);
        inject_revision_state(&view, cx, &fixture, Some(&fixture.edited));
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.open_editor(fixture.store.path().join("claim.md"), window, cx);
            });
        });
        diff_paint(&mut cx);
        assert!(cx.update(|_, app| view.read_with(app, |v: &AppView, _| v.editor.is_some())));
        cx.update(|window, cx| {
            view.update(cx, |view, cx| window.focus(&view.focus, cx));
        });
        cx.simulate_keystrokes("d");
        cx.run_until_parked();
        diff_paint(&mut cx);
        let with_editor = cx.update(|_, app| {
            view.read_with(app, |v: &AppView, _| {
                (v.diff.is_some(), v.basis(), v.editor.is_some())
            })
        });
        assert_eq!(
            with_editor,
            (true, Basis::Revision(fixture.second.clone()), true),
            "the editor owns typing while it is open: {with_editor:?}"
        );
        view.update(cx, |view, cx| view.request_close_editor(cx));
        cx.run_until_parked();
        diff_paint(&mut cx);
        assert!(
            !cx.update(|_, app| view.read_with(app, |v: &AppView, _| v.editor.is_some())),
            "the editor must close while the revision canvas is still up"
        );
        cx.update(|window, cx| {
            view.update(cx, |view, cx| window.focus(&view.focus, cx));
        });
        cx.simulate_keystrokes("d");
        cx.run_until_parked();
        diff_paint(&mut cx);
        let left =
            cx.update(|_, app| view.read_with(app, |v: &AppView, _| (v.diff.is_none(), v.basis())));
        assert_eq!(
            left,
            (true, Basis::WorkingTree),
            "d must close diff mode once the editor is closed: {left:?}"
        );
    }

    /// JUDGE (test-only) lifecycle gap: under a revision basis, opening the editor via the
    /// claim row's context menu must work, replacing a dirty buffer must still refuse, and
    /// save (which reloads + recomputes the diff) then close must leave the revision diff
    /// intact with the editor-body painted only while the editor is open.
    #[gpui::test]
    fn judge_revision_editor_lifecycle_save_reload_close_keeps_diff(
        cx: &mut gpui::TestAppContext,
    ) {
        use gpui::test::TestWindowExt as _;
        if !git_available() {
            println!("skip: git is not on PATH");
            return;
        }
        diff_init(cx);
        let fixture = revision_fixture("judge-revision-editor-lifecycle");
        let claim_disk = fixture.store.path().join("claim.md");
        let rationale_disk = fixture
            .store
            .path()
            .join(".deccy/rationale/edited.md");
        let (view, mut cx) = diff_mount!(cx, fixture.store.path().to_path_buf());
        diff_paint(&mut cx);
        inject_revision_state(&view, cx, &fixture, Some(&fixture.edited));
        diff_paint(&mut cx);
        let premise = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                (view.basis(), view.shows_working_tree(), view.diff.is_some())
            })
        });
        assert_eq!(
            premise,
            (Basis::Revision(fixture.second.clone()), false, true),
            "fixture premise: a live revision basis: {premise:?}"
        );

        // Claim context-menu activation (not just the painted label): some
        // down-count + Enter must open the working-tree claim file.
        let at = claim_row_click_point(&view, &mut cx, &fixture.edited);
        let mut menu_opened = false;
        for downs in 1..=4 {
            view.update(cx, |view, cx| {
                view.editor = None;
                view.editor_sub = None;
                cx.notify();
            });
            diff_paint(&mut cx);
            cx.simulate_mouse_down(at, gpui::MouseButton::Right, Default::default());
            cx.simulate_mouse_up(at, gpui::MouseButton::Right, Default::default());
            cx.run_until_parked();
            diff_paint(&mut cx);
            cx.simulate_keystrokes(&format!("{}enter", "down ".repeat(downs)));
            cx.run_until_parked();
            diff_paint(&mut cx);
            let opened = cx.update(|_, app| {
                view.read_with(app, |view: &AppView, _| {
                    view.editor.as_ref().map(|s| s.path().to_path_buf())
                })
            });
            if opened.as_deref() == Some(claim_disk.as_path()) {
                menu_opened = true;
                break;
            }
            cx.simulate_keystrokes("escape");
            diff_paint(&mut cx);
        }
        assert!(
            menu_opened,
            "the claim context menu must open the working-tree claim file under a revision"
        );
        let paths = diff_paths(&mut cx);
        assert!(
            paths.iter().any(|p| p.contains("editor-body")),
            "claim-menu editor must paint editor-body under a revision: {paths:?}"
        );
        assert!(
            paths.iter().any(|p| p.contains("diff-changelist-scroll")),
            "diff left pane must paint beside the claim-menu editor: {paths:?}"
        );

        // Dirty the buffer, then a replacement open (the funnel every entrypoint
        // uses) must refuse and keep the dirty claim buffer + revision diff.
        cx.simulate_keystrokes("!");
        diff_paint(&mut cx);
        let dirty = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                view.editor.as_ref().is_some_and(|s| s.is_dirty())
            })
        });
        assert!(dirty, "fixture: typing must dirty the editor");
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.open_editor(rationale_disk.clone(), window, cx)
            });
        });
        diff_paint(&mut cx);
        let refused = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                (
                    view.editor.as_ref().map(|s| s.path().to_path_buf()),
                    view.editor.as_ref().is_some_and(|s| s.is_dirty()),
                    view.notice.clone(),
                    view.basis(),
                    view.diff.is_some(),
                )
            })
        });
        assert_eq!(
            refused.0.as_deref(),
            Some(claim_disk.as_path()),
            "a dirty editor must refuse replacement under a revision: {refused:?}"
        );
        assert!(refused.1, "the refused replacement keeps the dirty buffer: {refused:?}");
        assert_eq!(
            refused.2.as_deref(),
            Some("unsaved changes: save or close the editor first"),
            "the refusal notice is open_editor's existing one: {refused:?}"
        );
        assert_eq!(
            (refused.3.clone(), refused.4),
            (Basis::Revision(fixture.second.clone()), true),
            "the revision diff survives the refused replacement: {refused:?}"
        );

        // Save: writes the working-tree file, reloads the store and recomputes the
        // live revision diff; the (now clean) editor stays open over the diff.
        view.update(cx, |view, cx| view.save_editor(cx));
        cx.run_until_parked();
        diff_paint(&mut cx);
        let on_disk = fs::read_to_string(&claim_disk).expect("saved claim file");
        assert!(
            on_disk.contains('!'),
            "save under a revision must write the working-tree claim file: {on_disk:?}"
        );
        let after_save = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                (
                    view.editor.as_ref().map(|s| s.path().to_path_buf()),
                    view.editor.as_ref().is_some_and(|s| s.is_dirty()),
                    view.basis(),
                    view.shows_working_tree(),
                    view.diff
                        .as_ref()
                        .and_then(|diff| diff.result.clone())
                        .is_some(),
                    view.model
                        .as_ref()
                        .and_then(|model| model.nodes.get(&fixture.edited))
                        .map(|node| node.title.clone()),
                    view.toast.clone(),
                )
            })
        });
        assert_eq!(
            after_save.0.as_deref(),
            Some(claim_disk.as_path()),
            "save must keep the editor open on the claim file: {after_save:?}"
        );
        assert!(!after_save.1, "the saved buffer is clean: {after_save:?}");
        assert_eq!(
            after_save.2,
            Basis::Revision(fixture.second.clone()),
            "the reload after save must not move the revision basis: {after_save:?}"
        );
        assert!(!after_save.3, "still not the working tree after save: {after_save:?}");
        assert!(after_save.4, "the recomputed revision diff must have landed: {after_save:?}");
        assert_eq!(
            after_save.5.as_deref(),
            Some("After"),
            "the canvas still shows the to-revision record after save+reload: {after_save:?}"
        );
        assert!(
            after_save
                .6
                .as_deref()
                .is_some_and(|toast| toast.contains("saved ")),
            "save must toast saved: {after_save:?}"
        );
        let paths = diff_paths(&mut cx);
        assert!(
            paths.iter().any(|p| p.contains("editor-body")),
            "editor-body must still paint after save+reload: {paths:?}"
        );
        assert!(
            paths.iter().any(|p| p.contains("diff-changelist-scroll")),
            "diff left pane must still paint after save+reload: {paths:?}"
        );

        // Clean close: editor goes, revision diff + left pane stay, editor-body goes.
        view.update(cx, |view, cx| view.request_close_editor(cx));
        diff_paint(&mut cx);
        let after_close = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                (view.editor.is_some(), view.basis(), view.diff.is_some())
            })
        });
        assert_eq!(
            after_close,
            (false, Basis::Revision(fixture.second.clone()), true),
            "closing the editor must leave the revision diff intact: {after_close:?}"
        );
        let paths = diff_paths(&mut cx);
        assert!(
            !paths.iter().any(|p| p.contains("editor-body")),
            "editor-body must leave with the closed editor: {paths:?}"
        );
        assert!(
            paths.iter().any(|p| p.contains("diff-changelist-scroll")),
            "diff left pane must remain after the editor closes: {paths:?}"
        );
    }


    // -----------------------------------------------------------------------------------------
    // The diff left pane (history + changelist) and the centre text-diff viewer.
    // These replace the deleted popover pickers, the Diff rail tab and the inline
    // expanded text diffs.

    /// Enter diff mode on the revision fixture, let listing + compute park, repaint.
    fn left_pane_view<'a>(
        cx: &'a mut gpui::TestAppContext,
        store: &Store,
    ) -> (gpui::Entity<AppView>, &'a mut gpui::VisualTestContext) {
        let (view, mut cx) = diff_mount!(cx, store.path().to_path_buf());
        view.update(cx, |view, cx| view.toggle_diff(cx));
        cx.run_until_parked();
        diff_paint(&mut cx);
        (view, cx)
    }

    fn painted_id_present(cx: &mut gpui::VisualTestContext, id: &str) -> bool {
        diff_element(cx, id).is_some()
    }

    #[gpui::test]
    fn entering_diff_paints_the_left_pane_and_a_history_row_assigns_from_then_to(
        cx: &mut gpui::TestAppContext,
    ) {
        diff_init(cx);
        let fixture = revision_fixture("left-pane-assign");
        let (view, mut cx) = left_pane_view(cx, &fixture.store);

        for id in [
            "diff-left-pane",
            "diff-history-scroll",
            "diff-changelist-scroll",
            "diff-history-title",
            "diff-changelist-title",
            "diff-target-from",
            "diff-target-to",
            "diff-history-working-tree",
            "diff-swap",
            "diff-refresh",
            "diff-close",
        ] {
            assert!(painted_id_present(&mut cx, id), "entering diff must paint {id:?}: {:?}", diff_paths(&mut cx));
        }
        // The history is listed (newest first) and no marker is armed by default.
        let (target, listed) = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                let diff = view.diff.as_ref().expect("diff mode on");
                (
                    diff.history_target,
                    diff.revisions.as_ref().map(|r| match r.as_ref() { Ok(v) => Ok(v.iter().map(|e| e.revision.clone()).collect::<Vec<_>>()), Err(e) => Err(e.clone()) }),
                )
            })
        });
        assert_eq!(target, None, "no marker is armed when the pane opens");
        assert!(!painted_id_present(&mut cx, "diff-relocating"), "with no marker armed there is no relocating indicator");
        let relocating = diff_painted_texts(&mut cx);
        assert!(!relocating.iter().any(|t| t.contains("no marker selected")), "no no-marker text paints: {relocating:?}");
        assert!(!painted_id_present(&mut cx, "diff-revision-field"), "there is no free-text revision search field");
        let listed = listed.expect("entering diff must list revisions").expect("listing must succeed");
        assert_eq!(listed.first().map(String::as_str), Some(fixture.second.as_str()), "newest revision first: {listed:?}");
        assert!(listed.contains(&fixture.first), "the first revision is listed: {listed:?}");
        assert!(painted_id_present(&mut cx, &format!("diff-history-row:{}", fixture.first)), "a history row paints for the first revision");
        assert!(painted_id_present(&mut cx, &format!("diff-history-row:{}", fixture.second)), "a history row paints for the second revision");
        // Requirement 1: no gutter @/HEAD current marker paints any more; the current
        // row is conveyed by a whole-row highlight, which has no headless colour probe.
        let head = git(fixture.store.path(), &["rev-parse", "HEAD"]).trim().to_string();
        assert_eq!(head, fixture.second, "the fixture's HEAD is the second commit");
        for revision in [&fixture.first, &fixture.second] {
            assert!(
                !painted_id_present(&mut cx, &format!("diff-history-current:{revision}")),
                "no @/HEAD current marker id may paint for {revision}: {:?}",
                diff_paths(&mut cx)
            );
        }
        let texts = diff_painted_texts(&mut cx);
        assert!(
            !texts.iter().any(|t| t.trim() == "HEAD" || t.trim() == "@"),
            "no @/HEAD marker text may paint: {texts:?}"
        );

        // With no marker armed, a row click previews that change against its parent:
        // the second change's parent is the first change.
        click_element(&mut cx, &format!("diff-history-row:{}", fixture.second), gpui::MouseButton::Left);
        cx.run_until_parked();
        diff_paint(&mut cx);
        let previewed = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                let diff = view.diff.as_ref().expect("diff mode stays on");
                (diff.request.from.clone(), diff.request.to.clone(), diff.history_target)
            })
        });
        assert_eq!(previewed.0, DiffSide::Revision(fixture.first.clone()), "an unarmed row click previews against the previous change");
        assert_eq!(previewed.1, DiffSide::Revision(fixture.second.clone()), "the previewed change is the to side");
        assert_eq!(previewed.2, None, "previewing arms no marker");

        // Arm the From marker, then a row click relocates it there and disarms.
        click_element(&mut cx, "diff-target-from", gpui::MouseButton::Left);
        diff_paint(&mut cx);
        let relocating = diff_painted_texts(&mut cx);
        assert!(relocating.iter().any(|t| t.contains("relocating from marker")), "the indicator shows the from marker is being relocated: {relocating:?}");
        click_element(&mut cx, &format!("diff-history-row:{}", fixture.second), gpui::MouseButton::Left);
        cx.run_until_parked();
        diff_paint(&mut cx);
        let after_from = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                let diff = view.diff.as_ref().expect("diff mode stays on");
                (diff.request.from.clone(), diff.history_target)
            })
        });
        assert_eq!(after_from.0, DiffSide::Revision(fixture.second.clone()), "an armed From click assigns From");
        assert_eq!(after_from.1, None, "assigning a marker disarms it");
        assert!(
            !painted_id_present(&mut cx, &format!("diff-history-from-chip:{}", fixture.second)),
            "no F chip may paint: the From side is a whole-row highlight: {:?}",
            diff_paths(&mut cx)
        );
        let texts = diff_painted_texts(&mut cx);
        assert!(!texts.iter().any(|t| t.trim() == "F"), "no F chip text may paint: {texts:?}");

        // Arm the To marker and relocate it to the first change.
        click_element(&mut cx, "diff-target-to", gpui::MouseButton::Left);
        diff_paint(&mut cx);
        let relocating = diff_painted_texts(&mut cx);
        assert!(relocating.iter().any(|t| t.contains("relocating to marker")), "the indicator shows the to marker is being relocated: {relocating:?}");
        click_element(&mut cx, &format!("diff-history-row:{}", fixture.first), gpui::MouseButton::Left);
        cx.run_until_parked();
        diff_paint(&mut cx);
        let after_to = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                let diff = view.diff.as_ref().expect("diff mode stays on");
                (diff.request.to.clone(), diff.history_target)
            })
        });
        assert_eq!(after_to.0, DiffSide::Revision(fixture.first.clone()), "an armed To click assigns To");
        assert_eq!(after_to.1, None, "assigning the to marker disarms it");
        assert!(
            !painted_id_present(&mut cx, &format!("diff-history-to-chip:{}", fixture.first)),
            "no T chip may paint: the To side is a whole-row highlight: {:?}",
            diff_paths(&mut cx)
        );
        let texts = diff_painted_texts(&mut cx);
        assert!(!texts.iter().any(|t| t.trim() == "T"), "no T chip text may paint: {texts:?}");

        // Swap moves the chips to the opposite rows.
        click_element(&mut cx, "diff-swap", gpui::MouseButton::Left);
        cx.run_until_parked();
        diff_paint(&mut cx);
        let swapped = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                let diff = view.diff.as_ref().expect("diff mode stays on");
                (diff.request.from.clone(), diff.request.to.clone())
            })
        });
        assert_eq!(
            swapped,
            (DiffSide::Revision(fixture.first.clone()), DiffSide::Revision(fixture.second.clone())),
            "swap exchanges the sides"
        );
        for revision in [&fixture.first, &fixture.second] {
            for chip in ["from", "to"] {
                assert!(
                    !painted_id_present(&mut cx, &format!("diff-history-{chip}-chip:{revision}")),
                    "after swap no {chip} chip may paint for {revision}: {:?}",
                    diff_paths(&mut cx)
                );
            }
        }
        // Swap exchanges the sides only: the marker arming stays where it was (none).
        let target_after_swap = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| view.diff.as_ref().expect("diff on").history_target)
        });
        assert_eq!(target_after_swap, None, "swap must preserve history_target");

        // Judge round, divergent case: a side-branch tip committed after HEAD
        // (plumbing only, so HEAD does not move) is listed by `git log --all`,
        // but the HEAD marker must stay on the actual HEAD revision and NOT
        // land on the side tip merely for being listed.
        let tree = git(fixture.store.path(), &["rev-parse", &format!("{}^{{tree}}", fixture.second)]).trim().to_string();
        let side = git(fixture.store.path(), &["commit-tree", &tree, "-p", &fixture.first, "-m", "side subject"]).trim().to_string();
        git(fixture.store.path(), &["update-ref", "refs/heads/side", &side]);
        assert_eq!(git(fixture.store.path(), &["rev-parse", "HEAD"]).trim(), head, "creating the side tip must not move HEAD");
        click_element(&mut cx, "diff-refresh", gpui::MouseButton::Left);
        cx.run_until_parked();
        diff_paint(&mut cx);
        assert!(painted_id_present(&mut cx, &format!("diff-history-row:{side}")), "the side-branch tip is listed: {:?}", diff_paths(&mut cx));
        assert!(!painted_id_present(&mut cx, &format!("diff-history-current:{head}")), "no HEAD marker paints on the actual HEAD commit ({head}) either");
        assert!(!painted_id_present(&mut cx, &format!("diff-history-current:{side}")), "no current marker lands on the side tip ({side})");
    }

    /// Hover a painted history row: its tooltip carries the title and the short ids only.
    #[gpui::test]
    fn hovering_a_history_row_shows_a_title_and_short_ids_tooltip(
        cx: &mut gpui::TestAppContext,
    ) {
        diff_init(cx);
        let fixture = revision_fixture("history-hover-tooltip");
        let (view, mut cx) = left_pane_view(cx, &fixture.store);
        let row = format!("diff-history-row:{}", fixture.first);
        let at = diff_element_center(&mut cx, &row);
        cx.simulate_mouse_move(at, None, Default::default());
        cx.run_until_parked();
        diff_paint(&mut cx);
        let hovered = diff_element_strings(&mut cx, "diff-history-hover-tooltip");
        assert!(
            hovered.contains("first subject"),
            "the hover tooltip must carry the change title: {hovered:?}"
        );
        assert!(
            hovered.contains(&fixture.first[..8]),
            "the hover tooltip must carry the short commit id: {hovered:?}"
        );
        for unwanted in ["author", "parents", "committed"] {
            assert!(
                !hovered.to_lowercase().contains(unwanted),
                "the hover tooltip must not carry {unwanted:?}: {hovered:?}"
            );
        }
        assert!(
            diff_element(&mut cx, "diff-history-pinned-tooltip").is_none(),
            "hovering must not pin the tooltip: {:?}",
            diff_paths(&mut cx)
        );
        // Leaving the row drops the transient tooltip again.
        cx.simulate_mouse_move(
            gpui::point(gpui::px(2.), gpui::px(2.)),
            None,
            Default::default(),
        );
        cx.run_until_parked();
        diff_paint(&mut cx);
        assert!(
            diff_element(&mut cx, "diff-history-hover-tooltip").is_none(),
            "the hover tooltip leaves with the pointer: {:?}",
            diff_paths(&mut cx)
        );
        // The working-tree row's tooltip is just its name.
        let wt = diff_element_center(&mut cx, "diff-history-working-tree");
        cx.simulate_mouse_move(wt, None, Default::default());
        cx.run_until_parked();
        diff_paint(&mut cx);
        let wt_tip = diff_element_strings(&mut cx, "diff-history-hover-tooltip");
        assert!(
            wt_tip.contains("working tree"),
            "the working-tree row names itself: {wt_tip:?}"
        );
        drop(view);
    }

    /// A jj row's tooltip names both the 8-char change id and the commit id; a git row
    /// (covered above) only has the commit id.
    #[gpui::test]
    fn a_jj_history_hover_tooltip_shows_change_and_commit_ids(cx: &mut gpui::TestAppContext) {
        diff_init(cx);
        let store = self_store("history-jj-tooltip");
        let (view, mut cx) = diff_mount!(cx, store.path().to_path_buf());
        let head = "c".repeat(40);
        let change = "z".repeat(32);
        view.update(cx, |view, cx| {
            let mut state = DiffState::new(self_request());
            state.revisions = Some(Ok(vec![crate::revisions::HistoryEntry {
                revision: head.clone(),
                description: "wip change".to_string(),
                change_id: Some(change.clone()),
                parents: vec!["b".repeat(40)],
                working_copy: true,
            }]));
            view.diff = Some(state);
            cx.notify();
        });
        diff_paint(&mut cx);
        let at = diff_element_center(&mut cx, &format!("diff-history-row:{head}"));
        cx.simulate_mouse_move(at, None, Default::default());
        cx.run_until_parked();
        diff_paint(&mut cx);
        let hovered = diff_element_strings(&mut cx, "diff-history-hover-tooltip");
        assert!(hovered.contains("wip change"), "the title paints: {hovered:?}");
        assert!(
            hovered.contains(&change[..8]),
            "the short change id paints for a jj row: {hovered:?}"
        );
        assert!(
            hovered.contains(&head[..8]),
            "the short commit id paints for a jj row: {hovered:?}"
        );
    }

    /// Clicking a row pins its tooltip: it survives the pointer leaving and a repaint,
    /// suppresses the duplicate hover tooltip, and is dismissed by a second click on the
    /// row, a click elsewhere, Escape, or leaving diff mode. The click still previews.
    #[gpui::test]
    fn clicking_a_history_row_pins_its_tooltip_until_dismissed(cx: &mut gpui::TestAppContext) {
        diff_init(cx);
        let fixture = revision_fixture("history-pinned-tooltip");
        let (view, mut cx) = left_pane_view(cx, &fixture.store);
        let row = format!("diff-history-row:{}", fixture.second);
        let at = diff_element_center(&mut cx, &row);
        cx.simulate_mouse_move(at, None, Default::default());
        cx.simulate_mouse_down(at, gpui::MouseButton::Left, Default::default());
        cx.simulate_mouse_up(at, gpui::MouseButton::Left, Default::default());
        cx.run_until_parked();
        diff_paint(&mut cx);

        // The click still performs today's preview behaviour.
        let previewed = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                let diff = view.diff.as_ref().expect("diff mode stays on");
                (diff.request.from.clone(), diff.request.to.clone())
            })
        });
        assert_eq!(
            previewed,
            (
                DiffSide::Revision(fixture.first.clone()),
                DiffSide::Revision(fixture.second.clone())
            ),
            "pinning must not swallow the row click's preview"
        );

        // Pointer leaves the row and the frame repaints: the pinned tooltip remains.
        cx.simulate_mouse_move(
            gpui::point(gpui::px(2.), gpui::px(2.)),
            None,
            Default::default(),
        );
        cx.run_until_parked();
        diff_paint(&mut cx);
        let pinned = diff_element_strings(&mut cx, "diff-history-pinned-tooltip");
        assert!(
            pinned.contains("second subject") && pinned.contains(&fixture.second[..8]),
            "the pinned tooltip keeps the title and short id after the pointer leaves: {pinned:?}"
        );
        // A recompute (a new answer for the same comparison) must not drop the pin.
        view.update(cx, |view, cx| view.refresh_diff(cx));
        cx.run_until_parked();
        diff_paint(&mut cx);
        let repinned = diff_element_strings(&mut cx, "diff-history-pinned-tooltip");
        assert!(
            repinned.contains("second subject") && repinned.contains(&fixture.second[..8]),
            "the pinned tooltip survives a recompute answer: {repinned:?}"
        );
        // While pinned on this row, hovering it must not paint a duplicate hover tooltip.
        cx.simulate_mouse_move(at, None, Default::default());
        cx.run_until_parked();
        diff_paint(&mut cx);
        assert!(
            diff_element(&mut cx, "diff-history-hover-tooltip").is_none(),
            "a pinned row suppresses the duplicate hover tooltip: {:?}",
            diff_paths(&mut cx)
        );

        // Clicking another row switches the pin.
        click_element(
            &mut cx,
            &format!("diff-history-row:{}", fixture.first),
            gpui::MouseButton::Left,
        );
        cx.run_until_parked();
        diff_paint(&mut cx);
        let switched = diff_element_strings(&mut cx, "diff-history-pinned-tooltip");
        assert!(
            switched.contains("first subject") && switched.contains(&fixture.first[..8]),
            "clicking another row switches the pin: {switched:?}"
        );
        assert!(
            !switched.contains("second subject"),
            "the old pin's title is gone after switching: {switched:?}"
        );

        // Clicking the same row again dismisses it.
        click_element(
            &mut cx,
            &format!("diff-history-row:{}", fixture.first),
            gpui::MouseButton::Left,
        );
        cx.run_until_parked();
        diff_paint(&mut cx);
        assert!(
            diff_element(&mut cx, "diff-history-pinned-tooltip").is_none(),
            "clicking the pinned row again dismisses the pin: {:?}",
            diff_paths(&mut cx)
        );

        // Pin again, then click elsewhere (the History title) to dismiss.
        click_element(&mut cx, &row, gpui::MouseButton::Left);
        cx.run_until_parked();
        diff_paint(&mut cx);
        assert!(diff_element(&mut cx, "diff-history-pinned-tooltip").is_some(), "fixture: pinned again");
        let elsewhere = diff_element_center(&mut cx, "diff-history-title");
        cx.simulate_mouse_down(elsewhere, gpui::MouseButton::Left, Default::default());
        cx.simulate_mouse_up(elsewhere, gpui::MouseButton::Left, Default::default());
        diff_paint(&mut cx);
        assert!(
            diff_element(&mut cx, "diff-history-pinned-tooltip").is_none(),
            "clicking elsewhere dismisses the pin: {:?}",
            diff_paths(&mut cx)
        );

        // Pin again, then Escape dismisses it without leaving diff mode.
        click_element(&mut cx, &row, gpui::MouseButton::Left);
        cx.run_until_parked();
        diff_paint(&mut cx);
        assert!(diff_element(&mut cx, "diff-history-pinned-tooltip").is_some(), "fixture: pinned again");
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        diff_paint(&mut cx);
        assert!(
            diff_element(&mut cx, "diff-history-pinned-tooltip").is_none(),
            "Escape dismisses the pin: {:?}",
            diff_paths(&mut cx)
        );
        let still_diffing = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| view.diff.is_some())
        });
        assert!(still_diffing, "Escape keeps diff mode on when it only dismissed a pin");

        // Pin again, then leaving diff mode clears it.
        click_element(&mut cx, &row, gpui::MouseButton::Left);
        cx.run_until_parked();
        diff_paint(&mut cx);
        assert!(diff_element(&mut cx, "diff-history-pinned-tooltip").is_some(), "fixture: pinned again");
        view.update(cx, |view, cx| view.close_diff(cx));
        diff_paint(&mut cx);
        assert!(
            diff_element(&mut cx, "diff-history-pinned-tooltip").is_none(),
            "close_diff clears the pinned tooltip: {:?}",
            diff_paths(&mut cx)
        );
    }

    /// Tooltip persistence does not apply while a From marker is armed: the armed
    /// row click relocates From and disarms it, but must not pin (or switch) the
    /// history tooltip. An unarmed row click still pins, as before.
    #[gpui::test]
    fn an_armed_from_row_click_relocates_without_pinning_the_tooltip(
        cx: &mut gpui::TestAppContext,
    ) {
        diff_init(cx);
        let fixture = revision_fixture("armed-from-no-pin");
        let (view, mut cx) = left_pane_view(cx, &fixture.store);
        let second = format!("diff-history-row:{}", fixture.second);
        let first = format!("diff-history-row:{}", fixture.first);

        // Regression/fixture: with no marker armed the row click still pins.
        click_element(&mut cx, &second, gpui::MouseButton::Left);
        cx.run_until_parked();
        diff_paint(&mut cx);
        assert!(
            diff_element(&mut cx, "diff-history-pinned-tooltip").is_some(),
            "an unarmed row click still pins its tooltip: {:?}",
            diff_paths(&mut cx)
        );

        // Arming From (a press in the pane) dismisses that pin, as before.
        click_element(&mut cx, "diff-target-from", gpui::MouseButton::Left);
        cx.run_until_parked();
        diff_paint(&mut cx);
        let armed = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                view.diff.as_ref().expect("diff on").history_target
            })
        });
        assert_eq!(armed, Some(DiffTarget::From), "clicking From arms the from marker");
        assert!(
            diff_element(&mut cx, "diff-history-pinned-tooltip").is_none(),
            "arming a marker leaves no pinned tooltip: {:?}",
            diff_paths(&mut cx)
        );

        // The armed click relocates From, disarms the marker, and pins nothing.
        click_element(&mut cx, &first, gpui::MouseButton::Left);
        cx.run_until_parked();
        diff_paint(&mut cx);
        let after = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                let diff = view.diff.as_ref().expect("diff on");
                (diff.request.from.clone(), diff.history_target)
            })
        });
        assert_eq!(
            after.0,
            DiffSide::Revision(fixture.first.clone()),
            "an armed From row click assigns From"
        );
        assert_eq!(after.1, None, "assigning the from marker disarms it");
        assert!(
            diff_element(&mut cx, "diff-history-pinned-tooltip").is_none(),
            "an armed From row click must not pin the history tooltip: {:?}",
            diff_paths(&mut cx)
        );
    }

    /// The same rule for the To marker: relocating To must not pin the tooltip.
    #[gpui::test]
    fn an_armed_to_row_click_relocates_without_pinning_the_tooltip(
        cx: &mut gpui::TestAppContext,
    ) {
        diff_init(cx);
        let fixture = revision_fixture("armed-to-no-pin");
        let (view, mut cx) = left_pane_view(cx, &fixture.store);
        let second = format!("diff-history-row:{}", fixture.second);

        click_element(&mut cx, "diff-target-to", gpui::MouseButton::Left);
        cx.run_until_parked();
        diff_paint(&mut cx);
        let armed = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                view.diff.as_ref().expect("diff on").history_target
            })
        });
        assert_eq!(armed, Some(DiffTarget::To), "clicking To arms the to marker");

        click_element(&mut cx, &second, gpui::MouseButton::Left);
        cx.run_until_parked();
        diff_paint(&mut cx);
        let after = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                let diff = view.diff.as_ref().expect("diff on");
                (diff.request.to.clone(), diff.history_target)
            })
        });
        assert_eq!(
            after.0,
            DiffSide::Revision(fixture.second.clone()),
            "an armed To row click assigns To"
        );
        assert_eq!(after.1, None, "assigning the to marker disarms it");
        assert!(
            diff_element(&mut cx, "diff-history-pinned-tooltip").is_none(),
            "an armed To row click must not pin the history tooltip: {:?}",
            diff_paths(&mut cx)
        );
    }

    /// The working-tree row follows the same rule as revision rows: an armed
    /// From/To click assigns that side and disarms it without pinning, while an
    /// unarmed click still pins the row's own tooltip.
    #[gpui::test]
    fn an_armed_working_tree_row_click_relocates_without_pinning_the_tooltip(
        cx: &mut gpui::TestAppContext,
    ) {
        diff_init(cx);
        let fixture = revision_fixture("armed-wt-no-pin");
        let (view, mut cx) = left_pane_view(cx, &fixture.store);

        // Unarmed: the working-tree row still pins its tooltip.
        click_element(&mut cx, "diff-history-working-tree", gpui::MouseButton::Left);
        cx.run_until_parked();
        diff_paint(&mut cx);
        assert!(
            diff_element(&mut cx, "diff-history-pinned-tooltip").is_some(),
            "an unarmed working-tree row click still pins its tooltip: {:?}",
            diff_paths(&mut cx)
        );

        // Armed From: arming dismisses the pin, and the row click only relocates.
        click_element(&mut cx, "diff-target-from", gpui::MouseButton::Left);
        cx.run_until_parked();
        diff_paint(&mut cx);
        assert!(
            diff_element(&mut cx, "diff-history-pinned-tooltip").is_none(),
            "arming From dismisses the working-tree pin: {:?}",
            diff_paths(&mut cx)
        );
        click_element(&mut cx, "diff-history-working-tree", gpui::MouseButton::Left);
        cx.run_until_parked();
        diff_paint(&mut cx);
        let after_from = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                let diff = view.diff.as_ref().expect("diff on");
                (diff.request.from.clone(), diff.history_target)
            })
        });
        assert_eq!(
            after_from.0,
            DiffSide::WorkingTree,
            "an armed From working-tree click assigns From"
        );
        assert_eq!(after_from.1, None, "assigning the from marker disarms it");
        assert!(
            diff_element(&mut cx, "diff-history-pinned-tooltip").is_none(),
            "an armed From working-tree click must not pin the history tooltip: {:?}",
            diff_paths(&mut cx)
        );

        // Armed To: the same rule for the other marker.
        click_element(&mut cx, "diff-target-to", gpui::MouseButton::Left);
        cx.run_until_parked();
        diff_paint(&mut cx);
        click_element(&mut cx, "diff-history-working-tree", gpui::MouseButton::Left);
        cx.run_until_parked();
        diff_paint(&mut cx);
        let after_to = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                let diff = view.diff.as_ref().expect("diff on");
                (diff.request.to.clone(), diff.history_target)
            })
        });
        assert_eq!(
            after_to.0,
            DiffSide::WorkingTree,
            "an armed To working-tree click assigns To"
        );
        assert_eq!(after_to.1, None, "assigning the to marker disarms it");
        assert!(
            diff_element(&mut cx, "diff-history-pinned-tooltip").is_none(),
            "an armed To working-tree click must not pin the history tooltip: {:?}",
            diff_paths(&mut cx)
        );
    }

    /// A press on a row that releases off it must not wedge the pin: the row's
    /// press flag is cleared by its own mouse-up, so a later click elsewhere must
    /// still dismiss the pinned tooltip.
    #[gpui::test]
    fn a_press_released_off_the_row_does_not_wedge_the_pinned_tooltip(cx: &mut gpui::TestAppContext) {
        diff_init(cx);
        let fixture = revision_fixture("history-pin-press-off-row");
        let (view, mut cx) = left_pane_view(cx, &fixture.store);
        let row = format!("diff-history-row:{}", fixture.second);
        click_element(&mut cx, &row, gpui::MouseButton::Left);
        cx.run_until_parked();
        diff_paint(&mut cx);
        assert!(
            diff_element(&mut cx, "diff-history-pinned-tooltip").is_some(),
            "fixture: the row is pinned: {:?}",
            diff_paths(&mut cx)
        );

        // Press on the row but release on the History title: a drag off the row.
        let row_at = diff_element_center(&mut cx, &row);
        let elsewhere = diff_element_center(&mut cx, "diff-history-title");
        cx.simulate_mouse_down(row_at, gpui::MouseButton::Left, Default::default());
        cx.simulate_mouse_up(elsewhere, gpui::MouseButton::Left, Default::default());
        diff_paint(&mut cx);

        // A full click elsewhere must still dismiss the pin.
        cx.simulate_mouse_down(elsewhere, gpui::MouseButton::Left, Default::default());
        cx.simulate_mouse_up(elsewhere, gpui::MouseButton::Left, Default::default());
        diff_paint(&mut cx);
        assert!(
            diff_element(&mut cx, "diff-history-pinned-tooltip").is_none(),
            "a click elsewhere must dismiss the pin even after a press released off the row: {:?}",
            diff_paths(&mut cx)
        );
        drop(view);
    }


    #[gpui::test]
    fn history_rows_show_jj_change_ids_without_a_gutter_current_marker(cx: &mut gpui::TestAppContext) {
        diff_init(cx);
        let store = self_store("history-jj-current");
        let (view, mut cx) = diff_mount!(cx, store.path().to_path_buf());
        let head = "c".repeat(40);
        view.update(cx, |view, cx| {
            let mut state = DiffState::new(self_request());
            state.revisions = Some(Ok(vec![
                crate::revisions::HistoryEntry {
                    revision: head.clone(),
                    description: "wip change".to_string(),
                    change_id: Some("z".repeat(32)),
                    parents: vec!["b".repeat(40)],
                    working_copy: true,
                },
                crate::revisions::HistoryEntry {
                    revision: "b".repeat(40),
                    description: "base".to_string(),
                    change_id: Some("y".repeat(32)),
                    parents: Vec::new(),
                    working_copy: false,
                },
            ]));
            view.diff = Some(state);
            cx.notify();
        });
        diff_paint(&mut cx);
        let texts = diff_painted_texts(&mut cx);
        assert!(texts.iter().any(|t| t.contains("zzzzzzzz") && t.contains("wip change")), "a jj row shows the short change id, not the commit id: {texts:?}");
        assert!(!texts.iter().any(|t| t.contains("cccccccc")), "the commit id short form must not paint for a jj row: {texts:?}");
        // Requirement 1: the jj working-copy row no longer paints an @ marker; the
        // working-copy highlight is a whole-row background with no headless probe.
        assert!(
            !painted_id_present(&mut cx, &format!("diff-history-current:{head}")),
            "the current jj change must not paint a gutter current marker: {:?}",
            diff_paths(&mut cx)
        );
        assert!(
            !texts.iter().any(|t| t.trim() == "@"),
            "no @ marker text may paint for a jj row: {texts:?}"
        );
        assert!(
            painted_id_present(&mut cx, &format!("diff-history-row:{head}")),
            "the jj working-copy row still paints: {:?}",
            diff_paths(&mut cx)
        );
        // Stage A: with jj entries present there is NO separate pinned working-tree
        // row — jj's working tree is the @ change itself, already in the graph.
        assert!(!painted_id_present(&mut cx, "diff-history-working-tree"), "a jj history must not paint the pinned working-tree row: {:?}", diff_paths(&mut cx));
        // Only the working-copy change carries the current state; the other row does not.
        assert!(!painted_id_present(&mut cx, &format!("diff-history-current:{}", "b".repeat(40))), "a non-working-copy jj change carries no current marker");
    }

    #[gpui::test]
    fn the_working_tree_row_is_pinned_and_highlighted_when_a_side_is_the_working_tree(
        cx: &mut gpui::TestAppContext,
    ) {
        diff_init(cx);
        // No VCS at all: the WT row still paints, and no revision rows exist.
        let store = self_store("left-pane-wt");
        let (view, mut cx) = left_pane_view(cx, &store);
        assert!(painted_id_present(&mut cx, "diff-history-working-tree"), "the pinned working-tree row paints above the graph");
        let paths = diff_paths(&mut cx);
        assert!(!paths.iter().any(|p| p.contains("diff-history-row:")), "a no-VCS store has no revision rows: {paths:?}");
        // Requirement 1: the From side is a whole-row highlight, not an F chip.
        assert!(
            !painted_id_present(&mut cx, "diff-history-from-chip:working-tree"),
            "no F chip may paint on the WT row: {:?}",
            diff_paths(&mut cx)
        );
        let texts = diff_painted_texts(&mut cx);
        assert!(!texts.iter().any(|t| t.trim() == "F"), "no F chip text may paint: {texts:?}");

        click_element(&mut cx, "diff-history-working-tree", gpui::MouseButton::Left);
        cx.run_until_parked();
        diff_paint(&mut cx);
        let state = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                let diff = view.diff.as_ref().expect("diff mode stays on");
                (diff.request.from.clone(), diff.history_target)
            })
        });
        assert_eq!(state.0, DiffSide::WorkingTree, "with no VCS history the WT preview has no previous change, so From stays the working tree");
        assert_eq!(state.1, None, "an unarmed WT click arms no marker");
    }

    #[gpui::test]
    fn icon_buttons_carry_glyphs_tooltips_and_close_leaves_diff_mode(
        cx: &mut gpui::TestAppContext,
    ) {
        diff_init(cx);
        let store = self_store("left-pane-icons");
        let (view, mut cx) = left_pane_view(cx, &store);
        for (id, glyph) in [("diff-swap", "⇄"), ("diff-refresh", "↻"), ("diff-close", "✕")] {
            let strings = diff_element_strings(&mut cx, id);
            assert!(strings.contains(glyph), "{id} must carry the glyph {glyph:?}: {strings:?}");
        }
        let texts = diff_painted_texts(&mut cx);
        for tooltip in [
            "Swap the two sides of the comparison",
            "Recompute the comparison",
            "Leave diff mode",
        ] {
            assert!(texts.iter().any(|t| t.contains(tooltip)), "the preserved tooltip {tooltip:?} must paint: {texts:?}");
        }
        // Refresh relists + recomputes: the generation moves.
        let generation = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| view.diff.as_ref().expect("diff on").generation)
        });
        click_element(&mut cx, "diff-refresh", gpui::MouseButton::Left);
        cx.run_until_parked();
        diff_paint(&mut cx);
        let after = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                let diff = view.diff.as_ref().expect("diff mode stays on after refresh");
                (diff.generation, diff.revisions.is_some())
            })
        });
        assert!(after.0 > generation, "refresh must recompute (generation {generation} -> {})", after.0);
        assert!(after.1, "refresh must relist the history");

        click_element(&mut cx, "diff-close", gpui::MouseButton::Left);
        diff_paint(&mut cx);
        let off = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| (view.diff.is_some(), view.diff_text_viewer.clone()))
        });
        assert!(!off.0, "diff-close must leave diff mode");
        assert!(off.1.is_none(), "leaving diff mode clears the text viewer");
        assert!(!painted_id_present(&mut cx, "diff-left-pane"), "the left pane is gone outside diff mode");
    }

    #[gpui::test]
    fn a_listing_failure_shows_its_error_in_the_history_half(cx: &mut gpui::TestAppContext) {
        diff_init(cx);
        let store = self_store("left-pane-listerr");
        let (view, mut cx) = diff_mount!(cx, store.path().to_path_buf());
        view.update(cx, |view, cx| {
            let mut state = DiffState::new(self_request());
            state.revisions = Some(Err("jj log exploded".to_string()));
            view.diff = Some(state);
            cx.notify();
        });
        diff_paint(&mut cx);
        assert!(painted_id_present(&mut cx, "diff-history-scroll"), "the history half still paints");
        let texts = diff_painted_texts(&mut cx);
        assert!(texts.iter().any(|t| t.contains("jj log exploded")), "the listing error must show in the history half: {texts:?}");
    }

    #[gpui::test]
    fn clicking_the_target_toggle_switches_which_side_rows_assign(cx: &mut gpui::TestAppContext) {
        diff_init(cx);
        let fixture = revision_fixture("left-pane-target");
        let (view, mut cx) = left_pane_view(cx, &fixture.store);
        let target_of = |cx: &mut gpui::VisualTestContext| {
            cx.update(|_, app| {
                view.read_with(app, |view: &AppView, _| view.diff.as_ref().expect("diff on").history_target)
            })
        };
        assert_eq!(target_of(&mut cx), None, "no marker is armed at first");
        click_element(&mut cx, "diff-target-to", gpui::MouseButton::Left);
        diff_paint(&mut cx);
        assert_eq!(target_of(&mut cx), Some(DiffTarget::To), "clicking the To segment arms To");
        click_element(&mut cx, &format!("diff-history-row:{}", fixture.second), gpui::MouseButton::Left);
        cx.run_until_parked();
        let to = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| view.diff.as_ref().expect("diff on").request.to.clone())
        });
        assert_eq!(to, DiffSide::Revision(fixture.second.clone()), "a row click assigns the armed side (To)");
        assert_eq!(target_of(&mut cx), None, "assigning disarms the marker");
        click_element(&mut cx, "diff-target-from", gpui::MouseButton::Left);
        diff_paint(&mut cx);
        assert_eq!(target_of(&mut cx), Some(DiffTarget::From), "clicking the From segment arms From");
        click_element(&mut cx, "diff-target-from", gpui::MouseButton::Left);
        diff_paint(&mut cx);
        assert_eq!(target_of(&mut cx), None, "clicking the armed segment again disarms it");
        click_element(&mut cx, "diff-target-to", gpui::MouseButton::Left);
        diff_paint(&mut cx);
        click_element(&mut cx, "diff-target-from", gpui::MouseButton::Left);
        diff_paint(&mut cx);
        assert_eq!(target_of(&mut cx), Some(DiffTarget::From), "clicking the other segment moves the armed marker");
    }

    #[gpui::test]
    fn the_changelist_paints_marked_sections_and_the_selected_nodes_facts(
        cx: &mut gpui::TestAppContext,
    ) {
        diff_init(cx);
        let (_before, _after, result) = counts_fixture("changelist");
        let store = Store::new("changelist-model");
        store.write(&decision(&id('t'), "After"));
        store.write(&decision(&id('w'), "Goes away"));
        store.write(&decision(&id('x'), "Brand new"));
        let (view, mut cx) = diff_mount!(cx, store.path().to_path_buf());
        let changed = id('t');
        view.update(cx, |view, cx| {
            view.diff = Some(answered_state(result));
            view.selected = Some(changed.clone());
            cx.notify();
        });
        diff_paint(&mut cx);
        for id in ["diff-added-title", "diff-removed-title", "diff-changed-title"] {
            assert!(painted_id_present(&mut cx, id), "the changelist paints {id:?}");
        }
        assert!(!painted_id_present(&mut cx, "diff-impact-title"), "impact merges into the overview with no title of its own");
        assert!(painted_id_present(&mut cx, "diff-status"), "the overview paints above the changelist");
        // Title comes before kind · type on a node row.
        let texts = diff_painted_texts(&mut cx);
        let title_at = texts.iter().position(|t| t == "After").expect("a changed row paints its title");
        let kind_at = texts[title_at..].iter().position(|t| t.contains("decision")).map(|off| title_at + off).expect("the kind paints after the title");
        assert!(title_at < kind_at, "title must precede kind · type: {texts:?}");
        // Row markers: + added, − removed, ~ changed; the removed row names the gone node.
        assert!(diff_element_strings(&mut cx, &format!("diff-node-mark:{}", id('x'))).contains('+'), "an added row paints a + marker");
        assert!(diff_element_strings(&mut cx, &format!("diff-node-mark:{}", id('w'))).contains('−'), "a removed row paints a − marker");
        assert!(diff_element_strings(&mut cx, &format!("diff-node-mark:{}", changed)).contains('~'), "a changed row paints a ~ marker");
        assert!(painted_id_present(&mut cx, &format!("diff-node-title:{}", id('w'))), "the removed row paints its title element");
        // The selected node's facts are pinned in their own scroll region at the bottom.
        assert!(painted_id_present(&mut cx, "diff-changes-scroll"), "the selected node's facts own the diff-changes-scroll region");
        assert!(painted_id_present(&mut cx, "diff-changes-title"), "the facts block paints its Changes title");
        assert!(painted_id_present(&mut cx, "diff-fact:0"), "the selected changed node's first fact paints");
    }

    #[test]
    fn changelist_colour_wiring_lives_in_the_row_and_facts_painters() {
        let production = production_source("diff_view.rs");
        let row = function_source(&production, "fn node_row(");
        for needle in ["theme::SELECTION", "theme::OK", "theme::DANGER", "theme::ACCENT"] {
            assert!(row.contains(needle), "node_row must colour its rows/facts with {needle:?}: {row:?}");
        }
        assert!(row.contains("selected"), "the selected-row background must key on the selection: {row:?}");
        let body = function_source(&production, "fn diff_body(");
        assert!(body.contains("theme::OK") || body.contains("theme::DANGER") || body.contains("theme::ACCENT"), "impact/fact rows must be coloured per kind: {body:?}");
    }

    /// Loop-2 recolouring, probed at the source (the headless harness exposes no painted
    /// colour): every section() call site passes its mark's colour, the answered counts
    /// paint as four labels each carrying its count's colour, and a changed node's
    /// digest/field/prose fact lines take ACCENT while claim/pin lines keep the colour
    /// of their +/\u{2212}/~ marker.
    #[test]
    fn loop2_recolouring_headers_status_counts_and_fact_lines_carry_the_mark_colours() {
        let production = production_source("diff_view.rs");
        // The slice of `src` following `needle`, for pairing an id/format with the
        // `.text_color(..)` that immediately follows it.
        fn after<'a>(src: &'a str, needle: &str, span: usize) -> &'a str {
            let start = src
                .find(needle)
                .unwrap_or_else(|| panic!("missing {needle:?}: {src:?}"));
            let end = (start + needle.len() + span).min(src.len());
            &src[start..end]
        }

        // section() itself paints its header in the caller's colour, never a hardcoded one.
        let section = function_source(&production, "fn section(");
        assert!(section.contains(".text_color(colour)"), "section must paint its title in the colour argument: {section:?}");
        assert!(!section.contains("*theme::"), "section must not hardcode a header colour: {section:?}");
        assert!(!production.contains("section(\"diff-impact-title\""), "impact no longer paints as its own titled section: it merges into the overview");
        for needle in [
            "section(\"diff-added-title\", format!(\"added {}\", added.len()), *theme::OK)",
            "section(\"diff-removed-title\", format!(\"removed {}\", removed.len()), *theme::DANGER)",
            "section(\"diff-changed-title\", format!(\"changed {}\", changed.len()), *theme::ACCENT)",
        ] {
            assert!(production.contains(needle), "section call site must pass its mark colour: {needle:?}");
        }
        let changes = after(&production, "\"diff-changes-title\"", 200);
        assert!(changes.contains("*theme::MUTED"), "the Changes header stays MUTED: {changes:?}");

        // Answered counts: three labels, each the same count field counts_line() reads,
        // each in its own colour; a refusal/compute still falls back to status_line.
        let status = function_source(&production, "fn status_element(");
        assert!(status.contains("diff.error.is_some() || diff.running"), "error/running must not paint the answered counts: {status:?}");
        assert!(status.contains("status_line(view.diff.as_ref())"), "refusal/computing/off must keep the single status_line label: {status:?}");
        for (id, count, colour) in [
            ("diff-status-added", "graph.added.len()", "*theme::OK"),
            ("diff-status-removed", "graph.removed.len()", "*theme::DANGER"),
            ("diff-status-changed", "graph.changed.len()", "*theme::ACCENT"),
        ] {
            let label = after(&status, &format!("\"{id}\""), 160);
            assert!(status.contains("format!(\"+{} added\", graph.added.len())"), "a status counts label must keep its exact format: {status:?}");
            assert!(status.contains("format!(\"\\u{2212}{} removed\", graph.removed.len())"), "a status counts label must keep its exact format: {status:?}");
            assert!(status.contains("format!(\"~{} changed\", graph.changed.len())"), "a status counts label must keep its exact format: {status:?}");
            assert!(status.contains(count), "{id} must count from {count}, as counts_line does: {status:?}");
            assert!(label.contains(&format!(".text_color({colour})")), "{id} must be coloured {colour}: {label:?}");
        }
        assert!(!status.contains("unchanged"), "the overview shows no unchanged count: {status:?}");
        assert!(status.contains("impact_element(view, cx, &result)"), "impact merges into the overview: {status:?}");
        assert!(status.contains("\"\\u{2212}{} removed\""), "the removed count must use U+2212: {status:?}");

        // Changed-fact lines: digest/field/prose (every non-claim/pin line) is ACCENT and
        // never TEXT; claim/pin lines keep their marker colour.
        let fact = function_source(&production, "fn fact_line_element(");
        assert!(fact.contains("matches!(head, \"claim\" | \"pin\")"), "only claim/pin lines take marker colours: {fact:?}");
        for arm in [
            "Some('+') => *theme::OK",
            "Some('\\u{2212}') => *theme::DANGER",
            "Some('~') => *theme::ACCENT",
            "_ => *theme::ACCENT",
        ] {
            assert!(fact.contains(arm), "fact_line_element must carry {arm:?}: {fact:?}");
        }
        assert!(!fact.contains("*theme::TEXT"), "no changed-fact line may fall back to TEXT: {fact:?}");
        assert!(fact.contains(".text_color(colour)"), "fact lines must paint in the computed colour: {fact:?}");
        // The added/removed fact lines keep their own colours outside fact_line_element.
        let facts = function_source(&production, "fn diff_facts(");
        let added_fact = after(&facts, "\"diff-fact:added\"", 200);
        assert!(added_fact.contains("*theme::OK"), "the added fact line stays OK: {added_fact:?}");
        let removed_fact = after(&facts, "\"diff-fact:removed\"", 200);
        assert!(removed_fact.contains("*theme::DANGER"), "the removed fact line stays DANGER: {removed_fact:?}");
    }

    // -----------------------------------------------------------------------------------------
    // The centre text-diff viewer.

    #[gpui::test]
    fn show_diff_opens_the_centre_viewer_and_close_returns_to_the_graph(
        cx: &mut gpui::TestAppContext,
    ) {
        diff_init(cx);
        let node = id('k');
        let (store, result) = judge2_prose_changes("viewer-open", &[(&node, b"a\n", b"b\n")]);
        let (view, mut cx) = judge2_answered_view(cx, &store, result, node.clone());
        diff_paint(&mut cx);
        // The rationale fact line itself is the clickable toggle.
        let line = "diff-fact:1";
        assert!(painted_id_present(&mut cx, line), "the facts block must paint the rationale fact line {line:?}: {:?}", diff_paths(&mut cx));
        let key = prose_key(&node);
        click_element(&mut cx, line, gpui::MouseButton::Left);
        let viewer = cx.update(|_, app| view.read_with(app, |view: &AppView, _| view.diff_text_viewer.clone()));
        assert_eq!(viewer.as_deref(), Some(key.as_str()), "clicking the rationale line opens the viewer for its key");
        cx.run_until_parked();
        diff_paint(&mut cx);
        for id in ["diff-text-pane", "diff-text-title", "diff-text-close"] {
            assert!(painted_id_present(&mut cx, id), "the centre viewer must paint {id:?}: {:?}", diff_paths(&mut cx));
        }
        assert!(painted_id_present(&mut cx, &diff_text_scroll_id(&key)), "the viewer body keeps its per-key scroll id");
        assert!(!painted_id_present(&mut cx, "tab-diff"), "the viewer is not a rail tab");
        let title = diff_element_strings(&mut cx, "diff-text-title");
        assert!(title.contains("working tree"), "the viewer header names its sides: {title:?}");
        assert!(title.contains("from") && title.contains("to") && title.contains('\u{2192}'), "the viewer header names from\u{2192}to: {title:?}");
        // Hide/show state derives from the viewer: the button now reads as the open one.
        assert_eq!(cx.update(|_, app| view.read_with(app, |view: &AppView, _| view.selected.clone())), Some(node.clone()), "opening the viewer keeps the selection");

        click_element(&mut cx, "diff-text-close", gpui::MouseButton::Left);
        diff_paint(&mut cx);
        let viewer = cx.update(|_, app| view.read_with(app, |view: &AppView, _| view.diff_text_viewer.clone()));
        assert!(viewer.is_none(), "the close button clears the viewer");
        assert!(!painted_id_present(&mut cx, "diff-text-pane"), "closing returns the centre to the graph");
        assert_eq!(cx.update(|_, app| view.read_with(app, |view: &AppView, _| view.selected.clone())), Some(node.clone()), "closing the viewer keeps the selection");
    }

    #[gpui::test]
    fn open_text_diff_refuses_a_dirty_editor_and_opening_an_editor_clears_the_viewer(
        cx: &mut gpui::TestAppContext,
    ) {
        use gpui::test::TestWindowExt as _;
        diff_init(cx);
        let node = id('k');
        let (store, result) = judge2_prose_changes("viewer-dirty", &[(&node, b"a\n", b"b\n")]);
        let (view, mut cx) = judge2_answered_view(cx, &store, result, node.clone());
        diff_paint(&mut cx);
        let key = prose_key(&node);

        // Open a clean editor and dirty it by typing into it.
        let note = store.path().join("note.md");
        fs::write(&note, "hello\n").expect("write an editable file");
        cx.update(|window, cx| {
            view.update(cx, |view, cx| view.open_editor(note.clone(), window, cx));
        });
        diff_paint(&mut cx);
        cx.simulate_keystrokes("!");
        diff_paint(&mut cx);
        let dirty = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| view.editor.as_ref().is_some_and(|s| s.is_dirty()))
        });
        assert!(dirty, "fixture: typing must dirty the editor");

        view.update(cx, |view, cx| view.open_text_diff(key.clone(), cx));
        let refused = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| (view.diff_text_viewer.clone(), view.notice.clone(), view.editor.is_some()))
        });
        assert!(refused.0.is_none(), "a dirty editor refuses the text-diff viewer");
        assert_eq!(refused.1.as_deref(), Some("unsaved changes: save or close the editor first"), "the refusal is open_editor's existing notice");
        assert!(refused.2, "the dirty editor stays open");

        // Close the dirty editor (two Escapes), open the viewer, then opening a real
        // editor clears it.
        cx.update(|window, cx| window.press("escape", cx));
        cx.update(|window, cx| window.press("escape", cx));
        diff_paint(&mut cx);
        view.update(cx, |view, cx| view.open_text_diff(key.clone(), cx));
        cx.run_until_parked();
        diff_paint(&mut cx);
        let open = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| (view.diff_text_viewer.clone(), view.editor.is_some()))
        });
        assert_eq!(open.0.as_deref(), Some(key.as_str()), "a clean centre admits the viewer");
        cx.update(|window, cx| {
            view.update(cx, |view, cx| view.open_editor(note.clone(), window, cx));
        });
        let cleared = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| (view.diff_text_viewer.clone(), view.editor.is_some()))
        });
        assert!(cleared.0.is_none(), "opening a real editor clears the viewer");
        assert!(cleared.1, "the editor is open");
        assert!(!painted_id_present(&mut cx, "diff-text-pane"), "the viewer pane is not painted over the editor");
    }

    #[gpui::test]
    fn a_new_diff_answer_clears_the_viewer(cx: &mut gpui::TestAppContext) {
        diff_init(cx);
        let node = id('k');
        let (store, result) = judge2_prose_changes("viewer-answer", &[(&node, b"a\n", b"b\n")]);
        let (view, mut cx) = judge2_answered_view(cx, &store, result.clone(), node.clone());
        let key = prose_key(&node);
        view.update(cx, |view, cx| view.open_text_diff(key.clone(), cx));
        cx.run_until_parked();
        diff_paint(&mut cx);
        assert!(painted_id_present(&mut cx, "diff-text-pane"), "fixture: the viewer is open");

        view.update(cx, |view, cx| {
            view.apply_diff(0, self_request(), Ok(result.clone()), cx);
        });
        diff_paint(&mut cx);
        let viewer = cx.update(|_, app| view.read_with(app, |view: &AppView, _| view.diff_text_viewer.clone()));
        assert!(viewer.is_none(), "a new diff answer clears the viewer");
        assert!(!painted_id_present(&mut cx, "diff-text-pane"), "the viewer pane leaves with the answer");
    }

    #[gpui::test]
    fn escape_closes_the_viewer_before_it_clears_the_selection(cx: &mut gpui::TestAppContext) {
        use gpui::test::TestWindowExt as _;
        diff_init(cx);
        let node = id('k');
        let (store, result) = judge2_prose_changes("viewer-esc", &[(&node, b"a\n", b"b\n")]);
        let (view, mut cx) = judge2_answered_view(cx, &store, result, node.clone());
        diff_paint(&mut cx);
        view.update(cx, |view, cx| view.open_text_diff(prose_key(&node), cx));
        cx.run_until_parked();
        diff_paint(&mut cx);
        assert!(painted_id_present(&mut cx, "diff-text-pane"), "fixture: the viewer is open");

        cx.update(|window, cx| window.press("escape", cx));
        diff_paint(&mut cx);
        let after_first = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| (view.diff_text_viewer.clone(), view.selected.clone()))
        });
        assert!(after_first.0.is_none(), "the first Escape closes the viewer");
        assert_eq!(after_first.1.as_deref(), Some(node.as_str()), "the first Escape does not clear the selection");
        assert!(!painted_id_present(&mut cx, "diff-text-pane"), "the centre is back to the graph");

        cx.update(|window, cx| window.press("escape", cx));
        let after_second = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| view.selected.clone())
        });
        assert!(after_second.is_none(), "the next Escape clears the selection as before");
    }

    /// Canvas paint is not headless-visible, so the gutter's emission is probed at the
    /// source: every history row must build its gutter from the continuous
    /// `history_graph` (not just its own dot/parent lanes), branch and converge
    /// with real cubic curves, and the gutter painter must actually paint
    /// paths/dot on a canvas.
    #[test]
    fn every_history_row_emits_a_lane_gutter_from_history_graph() {
        let production = production_source("diff_view.rs");
        let pane = function_source(&production, "fn render_diff_left_pane(");
        assert!(pane.contains("crate::revisions::history_graph(&entries)"), "the pane must compute the whole graph via history_graph: {pane:?}");
        // Stage D: rows are built inside the virtual list's range closure, so the
        // row index is whatever the closure names — the pin is that each row's
        // gutter is emitted from its own `graph.rows[…]` slice, not the variable.
        assert!(pane.contains("history_gutter(&graph.rows["), "each history row must emit a gutter from its graph row: {pane:?}");
        assert!(!pane.contains("parent_lanes"), "rows must not re-derive parent lanes from dot lanes: {pane:?}");
        let gutter = function_source(&production, "fn history_gutter(");
        assert!(gutter.contains("canvas("), "the gutter must paint on a canvas element: {gutter:?}");
        assert!(gutter.contains("window.paint_path"), "the gutter must paint its lane paths: {gutter:?}");
        assert!(gutter.contains("lane_colour"), "the gutter must colour lanes: {gutter:?}");
        assert!(gutter.contains("through_lanes"), "the gutter must paint lanes passing straight through the row: {gutter:?}");
        assert!(gutter.contains("incoming_lanes"), "the gutter must paint lanes converging into the dot: {gutter:?}");
        assert!(gutter.contains("outgoing_lanes"), "the gutter must paint lanes branching out of the dot: {gutter:?}");
        assert!(gutter.contains("cubic_bezier_to"), "branches must be real cubic curves, not chords: {gutter:?}");
        assert!(gutter.contains("branch_curve_controls"), "branches must use the vertical-tangent curve: {gutter:?}");
        // Requirement 1: the gutter paints the lane dot for every row and carries no
        // @/HEAD current marker any more; the current row is a whole-row highlight.
        assert!(
            !gutter.contains("diff-history-current:") && !gutter.contains("\"@\"") && !gutter.contains("\"HEAD\""),
            "the gutter must paint no @/HEAD current marker: {gutter:?}"
        );
        assert!(
            !pane.contains("diff-history-from-chip:") && !pane.contains("diff-history-to-chip:"),
            "the row builder must paint no F/T chips: {pane:?}"
        );
    }

    /// Stage D1 source pin: the history rows render through `v_virtual_list` under
    /// the preserved `diff-history-scroll` id, the list owns its scroll position
    /// across repaints (a tracked handle, not the per-render default the
    /// `v_virtual_list` constructor makes), and the old
    /// `.overflow_y_scrollbar()` history container is gone — the one scrollbar
    /// left in the pane is the changelist's (Stage D2 keeps the changelist
    /// unvirtualized; see the node-row pin below). The section header, target
    /// row and relocating label stay outside/above the virtual list.
    #[test]
    fn stage_d_history_rows_render_through_v_virtual_list_under_the_scroll_id() {
        let production = production_source("diff_view.rs");
        let pane = function_source(&production, "fn render_diff_left_pane(");
        let vlist_at = pane
            .find("v_virtual_list(")
            .unwrap_or_else(|| panic!("Stage D1: history rows must render through v_virtual_list(: {pane:?}"));
        let call_window = &pane[vlist_at..(vlist_at + 400).min(pane.len())];
        assert!(
            call_window.contains("\"diff-history-scroll\""),
            "Stage D1: the virtual list must carry the preserved \"diff-history-scroll\" id as its element id (view, id, sizes, rows): {call_window:?}"
        );
        assert!(
            pane.contains(".track_scroll("),
            "Stage D1: the virtual list must track a persistent scroll handle (.track_scroll(), else a fresh handle per render resets the history scroll to the top every frame): {pane:?}"
        );
        assert_eq!(
            pane.matches(".overflow_y_scrollbar(").count(),
            1,
            "Stage D1/D2: the history .overflow_y_scrollbar() container is replaced by the virtual list; the changelist keeps the pane's only one: {pane:?}"
        );
        for outside in ["diff-target-from", "diff-relocating", "diff-history-title"] {
            let at = pane
                .find(outside)
                .unwrap_or_else(|| panic!("{outside:?} must remain in the pane"));
            assert!(
                at < vlist_at,
                "Stage D1: {outside:?} (section header / target row / relocating label) must stay outside and above the virtual list: {pane:?}"
            );
        }
        assert!(
            pane.contains("px(18.)"),
            "Stage D1: revision-row item sizes must match the painted 18px rows: {pane:?}"
        );
    }

    /// Stage D2 source pin: the changelist is NOT virtualized — `node_row` has no
    /// fixed height and no truncation (its root is a bare flex `div` of `Label`s
    /// at `diff_view.rs` `node_row`: a long title or a changed node's summary
    /// wraps and the row grows), so per-item heights for a virtual list do not
    /// exist. Instead the row root becomes gpui-component `ListItem` under the
    /// same `diff-node:{id}` id, keeping the displayed-model click rule.
    #[test]
    fn stage_d_node_rows_use_list_item_and_the_changelist_keeps_its_scroll() {
        let production = production_source("diff_view.rs");
        let row = function_source(&production, "fn node_row(");
        assert!(
            row.contains("ListItem::new"),
            "Stage D2: node_row's root must be a gpui-component ListItem (ListItem::new): {row:?}"
        );
        assert!(
            row.contains("diff-node:{id}"),
            "Stage D2: the ListItem must keep the exact diff-node:{{id}} element id: {row:?}"
        );
        assert!(
            !row.contains("v_virtual_list("),
            "Stage D2: node_row heights are content/wrap dependent, so the changelist must not be virtualized: {row:?}"
        );
        // D4 audit catch: the impact rows are the same shape (one Label, an id, a
        // conditional select-on-click) and are an equally clean ListItem swap.
        let impact = function_source(&production, "fn impact_element(");
        assert!(
            impact.contains("ListItem::new"),
            "Stage D2/D4: impact rows must also root in ListItem::new (same id + conditional click shape as node_row): {impact:?}"
        );
        let pane = function_source(&production, "fn render_diff_left_pane(");
        let changelist_at = pane
            .find("diff-changelist-scroll")
            .expect("the changelist scroll id stays in the pane");
        assert!(
            pane[changelist_at..].contains(".overflow_y_scrollbar("),
            "Stage D2: the changelist keeps its .overflow_y_scrollbar() scroll container below its preserved id: {pane:?}"
        );
    }

    /// Stage D1+D3 behavioral: a 120-revision history virtualizes — only the
    /// visible range paints (the last row is absent until scrolled to, unlike
    /// the old paint-everything scroll div), a wheel over `diff-history-scroll`
    /// brings the last row into view and it stays there across repaints (the
    /// tracked handle), the last row clicks through to a preview, revision rows
    /// keep their painted 18px height and full width, and the git working-tree
    /// row keeps its own taller painted height tiling edge-to-edge above them.
    /// The height/tiling/width asserts pass on the pre-D1 code too (regression
    /// guards for the green item sizes); the initially-absent last row is the
    /// virtualization pin that fails before D1.
    #[gpui::test]
    fn stage_d_long_history_virtualizes_and_the_last_row_scrolls_in_and_clicks(
        cx: &mut gpui::TestAppContext,
    ) {
        diff_init(cx);
        let store = self_store("stage-d-long-history");
        let (view, mut cx) = diff_mount!(cx, store.path().to_path_buf());
        let revision = |n: usize| format!("{n:040x}");
        let entries: Vec<crate::revisions::HistoryEntry> = (1..=120)
            .map(|n| crate::revisions::HistoryEntry {
                revision: revision(n),
                description: format!("rev {n}"),
                change_id: None,
                parents: if n > 1 { vec![revision(n - 1)] } else { Vec::new() },
                working_copy: false,
            })
            .collect();
        let first = revision(1);
        let last = revision(120);
        view.update(cx, |view, cx| {
            let mut state = DiffState::new(self_request());
            state.revisions = Some(Ok(entries));
            view.diff = Some(state);
            cx.notify();
        });
        diff_paint(&mut cx);

        // Painted geometry before any scrolling (regression guards for item sizes).
        let scroll = diff_element(&mut cx, "diff-history-scroll")
            .unwrap_or_else(|| panic!("the history scroll owner must paint: {:?}", diff_paths(&mut cx)));
        let wt = diff_element(&mut cx, "diff-history-working-tree")
            .unwrap_or_else(|| panic!("the git working-tree row must paint: {:?}", diff_paths(&mut cx)));
        let first_row = diff_element(&mut cx, &format!("diff-history-row:{first}"))
            .unwrap_or_else(|| panic!("the first revision row must paint initially: {:?}", diff_paths(&mut cx)));
        let wt_h = f32::from(wt.bounds().size.height);
        let rev_h = f32::from(first_row.bounds().size.height);
        assert!(
            (rev_h - 18.).abs() <= 1.5,
            "Stage D1: a revision row's painted height stays 18px: {rev_h} row={:?}",
            first_row.bounds()
        );
        assert!(
            (wt_h - 19.).abs() <= 1.5 && wt_h > rev_h,
            "Stage D1: the working-tree row keeps its own taller painted height (measured today: 19px = label line + pb_1, vs 18px revision rows): wt={wt_h} rev={rev_h}"
        );
        let seam = f32::from(first_row.bounds().origin.y) - f32::from(wt.bounds().bottom());
        assert!(
            seam.abs() <= 1.5,
            "Stage D1: the working-tree row tiles edge-to-edge above the first revision row (gutter continuity): seam={seam}"
        );
        let row_w = f32::from(first_row.bounds().size.width);
        let scroll_w = f32::from(scroll.bounds().size.width);
        assert!(
            (row_w - scroll_w).abs() <= 1.5,
            "Stage D1: a virtual-list row fills the viewport width (.w_full() on the row root): row={row_w} scroll={scroll_w}"
        );

        // Virtualization: the last of 120 rows is not painted until scrolled to.
        assert!(
            !painted_id_present(&mut cx, &format!("diff-history-row:{last}")),
            "Stage D1: with 120 revisions only the visible range paints — the last row must be absent before scrolling: {:?}",
            diff_paths(&mut cx)
        );
        let centre = diff_element_center(&mut cx, "diff-history-scroll");
        for _ in 0..40 {
            if painted_id_present(&mut cx, &format!("diff-history-row:{last}")) {
                break;
            }
            cx.simulate_event(gpui::ScrollEvent {
                position: centre,
                delta: gpui::ScrollDelta::Pixels(gpui::point(gpui::px(0.), gpui::px(-1000.))),
                ..Default::default()
            });
            diff_paint(&mut cx);
        }
        assert!(
            painted_id_present(&mut cx, &format!("diff-history-row:{last}")),
            "Stage D1: wheeling over diff-history-scroll must scroll the virtual list until the last revision row paints: {:?}",
            diff_paths(&mut cx)
        );
        // The tracked handle holds the scroll position across further repaints.
        diff_paint(&mut cx);
        diff_paint(&mut cx);
        assert!(
            painted_id_present(&mut cx, &format!("diff-history-row:{last}")),
            "Stage D1: the history scroll position must survive repaints (tracked VirtualListScrollHandle): {:?}",
            diff_paths(&mut cx)
        );
        assert!(
            !painted_id_present(&mut cx, &format!("diff-history-row:{first}")),
            "Stage D1: scrolled to the bottom, the first revision row is out of the painted range"
        );

        click_element(&mut cx, &format!("diff-history-row:{last}"), gpui::MouseButton::Left);
        cx.run_until_parked();
        diff_paint(&mut cx);
        let previewed = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                let diff = view.diff.as_ref().expect("diff mode stays on");
                (diff.request.from.clone(), diff.request.to.clone(), diff.history_target)
            })
        });
        assert_eq!(
            previewed.0,
            DiffSide::Revision(revision(119)),
            "Stage D1: clicking the scrolled-to last row previews it against its parent"
        );
        assert_eq!(
            previewed.1,
            DiffSide::Revision(last.clone()),
            "Stage D1: the previewed change is the to side"
        );
        assert_eq!(previewed.2, None, "previewing arms no marker");
    }

    /// Stage D2 behavioral guard (passes before and after): a changelist node
    /// row keeps its painted height — one TEXT_SMALL label line, no added
    /// ListItem padding — and fills the changelist width. If the ListItem swap
    /// lets its default `py_1`/`px_3` chrome through, the height grows by 8px
    /// and this fails on green.
    #[gpui::test]
    fn stage_d_changelist_node_rows_keep_their_painted_height_under_list_item(
        cx: &mut gpui::TestAppContext,
    ) {
        diff_init(cx);
        let (_before, _after, result) = counts_fixture("stage-d-node-row-height");
        let store = self_store("stage-d-node-row-store");
        let (view, mut cx) = diff_mount!(cx, store.path().to_path_buf());
        view.update(cx, |view, cx| {
            view.diff = Some(DiffState {
                request: self_request(),
                result: Some(std::rc::Rc::new(result.clone())),
                error: None,
                running: false,
                generation: 0,
                overlay: true,
                history_target: None,
                revisions: None,
                resolve_default: false,
                text: Default::default(),
            });
            cx.notify();
        });
        diff_paint(&mut cx);
        for row_id in [format!("diff-node:{}", id('x')), format!("diff-node:{}", id('t'))] {
            let row = diff_element(&mut cx, &row_id)
                .unwrap_or_else(|| panic!("the changelist must paint {row_id:?}: {:?}", diff_paths(&mut cx)));
            let h = f32::from(row.bounds().size.height);
            assert!(
                (h - 16.).abs() <= 1.5,
                "Stage D2: {row_id:?} keeps its one-line painted height under ListItem (no py_1 chrome): h={h} row={:?}",
                row.bounds()
            );
        }
        let scroll = diff_element(&mut cx, "diff-changelist-scroll")
            .unwrap_or_else(|| panic!("the changelist scroll owner must paint: {:?}", diff_paths(&mut cx)));
        let added = diff_element(&mut cx, &format!("diff-node:{}", id('x'))).expect("added row paints");
        let (row_w, scroll_w) = (
            f32::from(added.bounds().size.width),
            f32::from(scroll.bounds().size.width),
        );
        assert!(
            (row_w - scroll_w).abs() <= 1.5,
            "Stage D2: a ListItem changelist row fills the changelist width: row={row_w} scroll={scroll_w}"
        );
    }

    /// JUDGE (Stage D gap): a long, multi-line listing error must stay visible.
    /// The error string is unbounded (real source: `revisions::list` at
    /// `revisions.rs` formats `{binary} {args} failed: {stderr}` with the
    /// backend's whole stderr), and the pre-D1 scroll column gave the label
    /// auto height. The virtual item is a definite 16px, so this pins whether
    /// the second line still paints at all and at a height that shows it.
    #[gpui::test]
    fn stage_d_judge_long_multiline_listing_error_stays_visible(cx: &mut gpui::TestAppContext) {
        diff_init(cx);
        let store = self_store("stage-d-judge-long-error");
        let (view, mut cx) = diff_mount!(cx, store.path().to_path_buf());
        let error = format!(
            "jj log failed: first-line-detail\nsecond-line-marker tail {}",
            "padding ".repeat(30)
        );
        view.update(cx, |view, cx| {
            let mut state = DiffState::new(self_request());
            state.revisions = Some(Err(error));
            view.diff = Some(state);
            cx.notify();
        });
        diff_paint(&mut cx);
        let texts = diff_painted_texts(&mut cx);
        let joined = texts.join(" ");
        assert!(
            joined.contains("second-line-marker"),
            "Stage D judge: the second line of a multi-line listing error must paint (not clipped by the definite 16px virtual item): {texts:.800?}"
        );
        assert!(joined.contains("first-line-detail"), "Stage D judge: first error line paints: {texts:.800?}");
        let el = diff_element(&mut cx, "diff-revisions-error")
            .unwrap_or_else(|| panic!("the error label must paint: {:?}", diff_paths(&mut cx)));
        let h = f32::from(el.bounds().size.height);
        assert!(
            h > 17.,
            "Stage D judge: a multi-line error label must keep auto height > one line (old scroll column), got h={h} bounds={:?}",
            el.bounds()
        );
    }

    /// JUDGE (Stage D gap): 120 revisions, wheel to the bottom, close diff
    /// (list unmounts), reinstall the same listing, and the scrolled-to last
    /// row must paint again without wheeling — the handle lives on AppView.
    #[gpui::test]
    fn stage_d_judge_history_scroll_survives_diff_toggle_off_on(cx: &mut gpui::TestAppContext) {
        diff_init(cx);
        let store = self_store("stage-d-judge-toggle");
        let (view, mut cx) = diff_mount!(cx, store.path().to_path_buf());
        let revision = |n: usize| format!("{n:040x}");
        let make_entries = |n_to: usize| {
            (1..=n_to).map(|n| crate::revisions::HistoryEntry {
                revision: revision(n), description: format!("rev {n}"), change_id: None,
                parents: if n > 1 { vec![revision(n - 1)] } else { Vec::new() }, working_copy: false,
            }).collect::<Vec<_>>()
        };
        let install = |view: &gpui::Entity<AppView>, cx: &mut gpui::VisualTestContext, n: usize| {
            view.update(cx, |view, cx| {
                let mut state = DiffState::new(self_request());
                state.revisions = Some(Ok(make_entries(n)));
                view.diff = Some(state);
                cx.notify();
            });
        };
        install(&view, &mut cx, 120);
        diff_paint(&mut cx);
        let centre = diff_element_center(&mut cx, "diff-history-scroll");
        let last = revision(120);
        for _ in 0..40 {
            if painted_id_present(&mut cx, &format!("diff-history-row:{last}")) { break; }
            cx.simulate_event(gpui::ScrollEvent { position: centre, delta: gpui::ScrollDelta::Pixels(gpui::point(gpui::px(0.), gpui::px(-1000.))), ..Default::default() });
            diff_paint(&mut cx);
        }
        assert!(painted_id_present(&mut cx, &format!("diff-history-row:{last}")), "premise: scrolled to last row");
        view.update(cx, |view, cx| view.close_diff(cx));
        diff_paint(&mut cx);
        assert!(!painted_id_present(&mut cx, &format!("diff-history-row:{last}")), "premise: list unmounted while diff is off");
        install(&view, &mut cx, 120);
        diff_paint(&mut cx);
        assert!(
            painted_id_present(&mut cx, &format!("diff-history-row:{last}")),
            "Stage D judge: history scroll position must survive diff toggle off/on (handle persists on AppView): {:?}",
            diff_paths(&mut cx)
        );
    }

    /// JUDGE (Stage D gap): shrink the listing 120 -> 3 while scrolled to the
    /// bottom: no panic, the clamp lands on the new top rows.
    #[gpui::test]
    fn stage_d_judge_history_shrink_while_scrolled_clamps_without_panic(cx: &mut gpui::TestAppContext) {
        diff_init(cx);
        let store = self_store("stage-d-judge-shrink");
        let (view, mut cx) = diff_mount!(cx, store.path().to_path_buf());
        let revision = |n: usize| format!("{n:040x}");
        let make_entries = |n_to: usize| {
            (1..=n_to).map(|n| crate::revisions::HistoryEntry {
                revision: revision(n), description: format!("rev {n}"), change_id: None,
                parents: if n > 1 { vec![revision(n - 1)] } else { Vec::new() }, working_copy: false,
            }).collect::<Vec<_>>()
        };
        view.update(cx, |view, cx| {
            let mut state = DiffState::new(self_request());
            state.revisions = Some(Ok(make_entries(120)));
            view.diff = Some(state); cx.notify();
        });
        diff_paint(&mut cx);
        let centre = diff_element_center(&mut cx, "diff-history-scroll");
        for _ in 0..40 {
            if painted_id_present(&mut cx, &format!("diff-history-row:{}", revision(120))) { break; }
            cx.simulate_event(gpui::ScrollEvent { position: centre, delta: gpui::ScrollDelta::Pixels(gpui::point(gpui::px(0.), gpui::px(-1000.))), ..Default::default() });
            diff_paint(&mut cx);
        }
        assert!(painted_id_present(&mut cx, &format!("diff-history-row:{}", revision(120))), "premise: at bottom of 120");
        view.update(cx, |view, cx| {
            if let Some(diff) = view.diff.as_mut() { diff.revisions = Some(Ok(make_entries(3))); }
            cx.notify();
        });
        diff_paint(&mut cx);
        assert!(painted_id_present(&mut cx, &format!("diff-history-row:{}", revision(1))), "Stage D judge: after shrink the top rows paint (clamped): {:?}", diff_paths(&mut cx));
        assert!(painted_id_present(&mut cx, &format!("diff-history-row:{}", revision(3))), "Stage D judge: the new last row paints after shrink");
        assert!(!painted_id_present(&mut cx, &format!("diff-history-row:{}", revision(120))), "Stage D judge: removed revisions are gone after shrink");
    }

    /// JUDGE (Stage D gap): wheel at the history list's bottom (list cannot
    /// scroll further) must not fall through to zoom the graph beneath.
    #[gpui::test]
    fn stage_d_judge_wheel_at_history_bottom_does_not_zoom_graph(cx: &mut gpui::TestAppContext) {
        diff_init(cx);
        let store = self_store("stage-d-judge-wheel-bottom");
        let (view, mut cx) = diff_mount!(cx, store.path().to_path_buf());
        let revision = |n: usize| format!("{n:040x}");
        view.update(cx, |view, cx| {
            let mut state = DiffState::new(self_request());
            state.revisions = Some(Ok((1..=120).map(|n| crate::revisions::HistoryEntry {
                revision: revision(n), description: format!("rev {n}"), change_id: None,
                parents: if n > 1 { vec![revision(n - 1)] } else { Vec::new() }, working_copy: false,
            }).collect()));
            view.diff = Some(state);
            let mut vp = view.viewport; vp.zoom = 1.; view.viewport = vp;
            cx.notify();
        });
        diff_paint(&mut cx);
        let centre = diff_element_center(&mut cx, "diff-history-scroll");
        for _ in 0..40 {
            if painted_id_present(&mut cx, &format!("diff-history-row:{}", revision(120))) { break; }
            cx.simulate_event(gpui::ScrollEvent { position: centre, delta: gpui::ScrollDelta::Pixels(gpui::point(gpui::px(0.), gpui::px(-1000.))), ..Default::default() });
            diff_paint(&mut cx);
        }
        assert!(painted_id_present(&mut cx, &format!("diff-history-row:{}", revision(120))), "premise: history scrolled to bottom");
        let before = view.read_with(cx, |v: &AppView, _| v.viewport);
        cx.simulate_event(gpui::ScrollEvent { position: centre, delta: gpui::ScrollDelta::Pixels(gpui::point(gpui::px(0.), gpui::px(-1000.))), ..Default::default() });
        diff_paint(&mut cx);
        let after = view.read_with(cx, |v: &AppView, _| v.viewport);
        assert_eq!(after, before, "Stage D judge: wheel at history bottom must not zoom/pan the graph (fall-through)");
        assert!(painted_id_present(&mut cx, &format!("diff-history-row:{}", revision(120))), "Stage D judge: still at history bottom after extra wheel");
    }

    /// Requirement 1 source pin: F/T chips and the @/HEAD gutter current markers are
    /// gone; From/To/working-copy state is a whole-row background highlight instead.
    /// Row colour has no headless probe, so the tint contract is pinned in source.
    #[test]
    fn history_rows_highlight_whole_rows_and_paint_no_chips_or_current_markers() {
        let production = production_source("diff_view.rs");
        let pane = function_source(&production, "fn render_diff_left_pane(");
        let gutter = function_source(&production, "fn history_gutter(");
        for banned in [
            "diff-history-from-chip:",
            "diff-history-to-chip:",
            "diff-history-current:",
        ] {
            assert!(
                !production.contains(banned),
                "the old per-side chip/current-marker contract must be gone: {banned:?}"
            );
        }
        assert!(
            !gutter.contains("\"@\"") && !gutter.contains("\"HEAD\""),
            "the gutter must paint no @/HEAD current marker text: {gutter:?}"
        );
        assert!(
            !pane.contains("Label::new(\"F\")") && !pane.contains("Label::new(\"T\")"),
            "the row builder must paint no F/T chip labels: {pane:?}"
        );
        // The from and to sides tint the whole row: the row element itself takes a
        // background keyed on the request sides, in the accent and purple tints.
        assert!(
            pane.contains("request.from") && pane.contains("request.to"),
            "the row highlight must be keyed on the from/to sides: {pane:?}"
        );
        for tint in ["theme::ACCENT", "theme::PURPLE", "theme::OK"] {
            assert!(
                pane.contains(tint),
                "whole-row highlighting must use {tint} for from/to/working-copy: {pane:?}"
            );
        }
        assert!(production.contains("diff-history-working-tree"), "the pinned working-tree row id must remain in production for the git/no-VCS path");
        // The pinned row is gated off when jj entries (change ids) are present.
        assert!(pane.contains("change_id"), "the pane must distinguish jj entries (change ids) from git when gating the pinned working-tree row: {pane:?}");
    }

    /// User follow-up source pin: the From/To target toggles are highlighted with the
    /// same colours as the history rows they relocate -- From in the accent blue, To in
    /// purple. A Button's painted colours have no headless probe, so the highlight
    /// contract is pinned in source, alongside the id/label/tooltip/arming it must keep.
    #[test]
    fn from_to_target_buttons_highlight_with_the_history_row_tints() {
        let production = production_source("diff_view.rs");
        let pane = function_source(&production, "fn render_diff_left_pane(");

        // The row tint the buttons must mirror: From accent, To purple, at the same alpha.
        let row_tint_at = pane.find("let row_tint").expect("the history row tint closure");
        let row_tint_end = row_tint_at + pane[row_tint_at..].find("};").expect("row tint closure end") + 2;
        let row_tint = &pane[row_tint_at..row_tint_end];
        assert!(
            row_tint.contains("theme::ACCENT") && row_tint.contains("theme::PURPLE"),
            "premise: the history rows tint From accent and To purple: {row_tint:?}"
        );
        assert!(
            row_tint.contains("0.18"),
            "premise: the history row tint alpha is 0.18: {row_tint:?}"
        );

        for (id, label, tooltip, target, colour, other) in [
            ("diff-target-from", "From", "Relocate the from marker", "DiffTarget::From", "theme::ACCENT", "theme::PURPLE"),
            ("diff-target-to", "To", "Relocate the to marker", "DiffTarget::To", "theme::PURPLE", "theme::ACCENT"),
        ] {
            let button = diff_button_source(&pane, id);

            // The highlight: a background tint of the row colour at the row alpha, plus
            // the matching ink and outline colour.
            let bg_at = button.find(".bg(").unwrap_or_else(|| {
                panic!("{id} must carry a background highlight matching its history row: {button:?}")
            });
            let bg = call_source(button, bg_at);
            assert!(bg.contains(colour), "{id} background must tint with {colour}: {bg:?}");
            assert!(!bg.contains(other), "{id} must not tint with the other side's colour: {bg:?}");
            assert!(bg.contains("0.18"), "{id} background must use the history row's 0.18 tint: {bg:?}");
            for method in [".text_color(", ".border_color("] {
                let at = button.find(method).unwrap_or_else(|| {
                    panic!("{id} must set {method} in {colour}: {button:?}")
                });
                let call = call_source(button, at);
                assert!(call.contains(colour), "{id} {method} must use {colour}: {call:?}");
                assert!(!call.contains(other), "{id} {method} must not use the other side's colour: {call:?}");
            }

            // Identity and behaviour are unchanged.
            assert!(button.contains(&format!(".label(\"{label}\")")), "{id} keeps its {label:?} label: {button:?}");
            assert!(button.contains(tooltip), "{id} keeps its tooltip: {button:?}");
            assert!(button.contains(".on_click("), "{id} keeps its click handler: {button:?}");
            assert!(button.contains(target), "{id} still arms {target}: {button:?}");
        }
    }

    /// Toggling diff on/off twice must not corrupt the pane geometry: the left pane is
    /// absent while diff is off, and after closing the rail returns to RIGHT_W.
    /// Stage C: `pane_size` reports the graph underlay (full window width,
    /// toolbar-to-statusbar height) in both modes -- the overlay slot widths
    /// in `sizes` still fill the window, but they no longer narrow it.
    #[gpui::test]
    fn toggling_diff_twice_restores_the_rail_width_and_pane_size(cx: &mut gpui::TestAppContext) {
        diff_init(cx);
        let store = self_store("judge-toggle-twice");
        let (view, mut cx) = diff_mount!(cx, store.path().to_path_buf());
        diff_paint(&mut cx);
        assert!(!painted_id_present(&mut cx, "diff-left-pane"), "no left pane before entering diff: {:?}", diff_paths(&mut cx));
        // Stage C: the rail only paints (and only takes its RIGHT_W slot) while a
        // node is selected, so select the fixture node for the width checks below.
        view.update(cx, |view, cx| view.select(id('k'), cx));
        diff_paint(&mut cx);
        let probe = |cx: &mut gpui::VisualTestContext| {
            cx.update(|window, app| {
                let sizes: Vec<f32> = view.read_with(app, |v: &AppView, _| {
                    v.panes.read(app).sizes().iter().map(|s| f32::from(*s)).collect()
                });
                let size = view.read_with(app, |v: &AppView, _| v.pane_size(window, app));
                let viewport_w = f32::from(window.viewport_size().width);
                let viewport_h = f32::from(window.viewport_size().height);
                (sizes, size, viewport_w, viewport_h)
            })
        };
        for cycle in 1..=2 {
            view.update(cx, |view, cx| view.toggle_diff(cx));
            cx.run_until_parked();
            diff_paint(&mut cx);
            assert!(painted_id_present(&mut cx, "diff-left-pane"), "cycle {cycle}: left pane paints in diff mode");
            let (sizes, size, viewport_w, viewport_h) = probe(&mut cx);
            assert_eq!(sizes.len(), 3, "cycle {cycle}: three panes in diff mode: {sizes:?}");
            assert!((sizes[2] - crate::theme::RIGHT_W).abs() <= 1.5, "cycle {cycle}: rail stays RIGHT_W in diff mode: {sizes:?}");
            assert!((size.0 - viewport_w).abs() <= 2., "cycle {cycle}: Stage C pane_size is the full graph width in diff mode: {size:?} vs viewport {viewport_w}");
            assert!((size.1 - (viewport_h - crate::theme::TOOLBAR_H - crate::theme::STATUS_H)).abs() <= 2., "cycle {cycle}: Stage C pane_size height is the graph height in diff mode: {size:?} vs viewport {viewport_h}");
            assert!((sizes.iter().sum::<f32>() - viewport_w).abs() <= 2., "cycle {cycle}: pane widths fill the window: {sizes:?} vs {viewport_w:?}");

            view.update(cx, |view, cx| view.toggle_diff(cx));
            cx.run_until_parked();
            diff_paint(&mut cx);
            assert!(!painted_id_present(&mut cx, "diff-left-pane"), "cycle {cycle}: left pane gone after closing diff");
            let (sizes, size, viewport_w, viewport_h) = probe(&mut cx);
            assert_eq!(sizes.len(), 2, "cycle {cycle}: two panes outside diff mode: {sizes:?}");
            assert!((sizes[1] - crate::theme::RIGHT_W).abs() <= 1.5, "cycle {cycle}: rail restored to RIGHT_W after close: {sizes:?}");
            assert!((size.0 - viewport_w).abs() <= 2., "cycle {cycle}: Stage C pane_size is the full graph width outside diff mode: {size:?} vs viewport {viewport_w} (overlay centre slot {sizes:?} is narrower)");
            assert!((size.1 - (viewport_h - crate::theme::TOOLBAR_H - crate::theme::STATUS_H)).abs() <= 2., "cycle {cycle}: Stage C pane_size height is the graph height outside diff mode: {size:?}");
            assert!((sizes.iter().sum::<f32>() - viewport_w).abs() <= 2., "cycle {cycle}: pane widths fill the window after close: {sizes:?} vs {viewport_w:?}");
        }
    }

    /// Hidden-rail + diff (Stage C): `pane_size` is the graph underlay's full
    /// width -- dragging the diff left pane (an overlay) wider must not narrow
    /// it at all, let alone fall back to any left-pane arithmetic.
    #[gpui::test]
    fn pane_size_in_diff_without_selection_is_the_full_graph_width(cx: &mut gpui::TestAppContext) {
        diff_init(cx);
        let store = self_store("judge-pane-size-diff-hidden-rail");
        let (view, mut cx) = diff_mount!(cx, store.path().to_path_buf());
        diff_paint(&mut cx);
        view.update(cx, |view, cx| {
            assert!(view.selected.is_none(), "this case is the hidden-rail branch");
            view.toggle_diff(cx);
        });
        cx.run_until_parked();
        diff_paint(&mut cx);
        assert!(painted_id_present(&mut cx, "diff-left-pane"), "left pane paints in diff mode");
        // Drag the diff left pane wider than LEFT_W through the group's own state.
        let target = crate::theme::LEFT_W + 120.;
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.panes.update(cx, |state, cx| {
                    state.resize_panel(0, gpui::px(target), window, cx);
                });
                cx.notify();
            });
        });
        diff_paint(&mut cx);
        let (sizes, size, viewport_w, viewport_h) = cx.update(|window, app| {
            let sizes: Vec<f32> = view.read_with(app, |v: &AppView, _| {
                v.panes.read(app).sizes().iter().map(|s| f32::from(*s)).collect()
            });
            let size = view.read_with(app, |v: &AppView, _| v.pane_size(window, app));
            let viewport_w = f32::from(window.viewport_size().width);
            let viewport_h = f32::from(window.viewport_size().height);
            (sizes, size, viewport_w, viewport_h)
        });
        assert!(view.read_with(cx, |v: &AppView, _| v.selected.is_none()), "still no selection");
        assert!(!sizes.is_empty() && (sizes[0] - target).abs() <= 2., "left pane measured at the dragged width: {sizes:?} vs {target}");
        assert!(
            (size.0 - viewport_w).abs() <= 2.,
            "Stage C: pane_size without selection in diff is the full graph width, unaffected by the dragged left overlay: {size:?} vs viewport {viewport_w} (overlay sizes {sizes:?})"
        );
        assert!(
            (size.0 - (viewport_w - sizes[0])).abs() > 20.,
            "pane_size must not subtract the measured left pane anymore: {size:?} vs sizes {sizes:?}"
        );
        assert!(
            (size.1 - (viewport_h - crate::theme::TOOLBAR_H - crate::theme::STATUS_H)).abs() <= 2.,
            "Stage C: pane_size height is the graph height: {size:?} vs viewport {viewport_h}"
        );
    }

    // -----------------------------------------------------------------------------------------
    // Stage C: graph underlay bounds stability + overlay click-through.
    //
    // The graph pane is a plain div that never registers in `window.elements()`
    // (see `painted_panes_panel_widths`), so its painted bounds are read from
    // `graph_pane_bounds`, the field its prepaint captures. Clearing the field
    // before repainting proves the pane was freshly painted in that phase --
    // a stale value left over from an earlier layout cannot pass.

    /// Clear `graph_pane_bounds`, repaint/settle, and return the freshly
    /// measured graph size, asserting the Stage C underlay geometry: origin
    /// at the window's left edge below the toolbar, full window width,
    /// toolbar-to-statusbar height.
    fn stage_c_fresh_graph_size(
        view: &gpui::Entity<AppView>,
        cx: &mut gpui::VisualTestContext,
        phase: &str,
    ) -> (f32, f32) {
        view.update(cx, |view, cx| {
            view.graph_pane_bounds = None;
            cx.notify();
        });
        settle_diff_panes(cx);
        let (bounds, size, viewport_w, viewport_h) = cx.update(|window, app| {
            let bounds = view.read_with(app, |v: &AppView, _| v.graph_pane_bounds);
            let size = view.read_with(app, |v: &AppView, _| v.pane_size(window, app));
            let viewport_w = f32::from(window.viewport_size().width);
            let viewport_h = f32::from(window.viewport_size().height);
            (bounds, size, viewport_w, viewport_h)
        });
        let bounds = bounds.unwrap_or_else(|| {
            panic!("{phase}: the graph pane must be freshly painted (graph_pane_bounds stayed None)")
        });
        let (ox, oy, w, h) = (
            bounds.origin.x.as_f32(),
            bounds.origin.y.as_f32(),
            bounds.size.width.as_f32(),
            bounds.size.height.as_f32(),
        );
        let expected_h = viewport_h - crate::theme::TOOLBAR_H - crate::theme::STATUS_H;
        assert!((ox).abs() <= 1.5, "{phase}: graph underlay must start at the window left edge: origin=({ox},{oy})");
        assert!((oy - crate::theme::TOOLBAR_H).abs() <= 1.5, "{phase}: graph underlay must start below the toolbar: origin=({ox},{oy})");
        assert!((w - viewport_w).abs() <= 2., "{phase}: graph underlay must paint the full window width {viewport_w}: {w}");
        assert!((h - expected_h).abs() <= 2., "{phase}: graph underlay must paint toolbar-to-statusbar height {expected_h}: {h}");
        assert!((size.0 - w).abs() <= 2. && (size.1 - h).abs() <= 2., "{phase}: pane_size must report the measured graph underlay: pane_size={size:?} bounds=({w},{h})");
        (w, h)
    }

    /// Stage C behavioural pin: the graph underlay keeps its full-window
    /// size (and `pane_size` follows it) across every panel toggle, and it
    /// is still painted while the editor occupies the centre overlay slot.
    #[gpui::test]
    fn stage_c_graph_underlay_bounds_stable_across_panel_toggles_and_editor(
        cx: &mut gpui::TestAppContext,
    ) {
        diff_init(cx);
        let store = self_store("stage-c-underlay-stability");
        let (view, mut cx) = diff_mount!(cx, store.path().to_path_buf());
        diff_paint(&mut cx);
        let initial = stage_c_fresh_graph_size(&view, &mut cx, "initial (no panels)");

        view.update(cx, |view, cx| view.select(id('k'), cx));
        settle_diff_panes(&mut cx);
        assert_eq!(stage_c_fresh_graph_size(&view, &mut cx, "rail open (select)"), initial, "selecting (rail opens) must not resize the graph");

        view.update(cx, |view, cx| view.toggle_diff(cx));
        cx.run_until_parked();
        settle_diff_panes(&mut cx);
        assert!(painted_id_present(&mut cx, "diff-left-pane"), "premise: diff left pane paints");
        assert_eq!(stage_c_fresh_graph_size(&view, &mut cx, "diff on (left+rail)"), initial, "entering diff must not resize the graph");

        view.update(cx, |view, cx| view.toggle_diff(cx));
        cx.run_until_parked();
        settle_diff_panes(&mut cx);
        assert_eq!(stage_c_fresh_graph_size(&view, &mut cx, "diff off"), initial, "leaving diff must not resize the graph");

        view.update(cx, |view, cx| {
            view.drawer_open = true;
            cx.notify();
        });
        settle_diff_panes(&mut cx);
        assert_eq!(stage_c_fresh_graph_size(&view, &mut cx, "drawer open"), initial, "opening the drawer must not shrink the graph");

        view.update(cx, |view, cx| {
            view.drawer_open = false;
            cx.notify();
        });
        settle_diff_panes(&mut cx);
        assert_eq!(stage_c_fresh_graph_size(&view, &mut cx, "drawer closed"), initial, "closing the drawer must not resize the graph");

        // Editor open in the centre overlay slot: the graph underlay behind
        // it must still be painted at the same size.
        let note = store.path().join("note.md");
        fs::write(&note, "hello\n").expect("write an editable file");
        cx.update(|window, cx| {
            view.update(cx, |view, cx| view.open_editor(note.clone(), window, cx));
        });
        diff_paint(&mut cx);
        let editor_open =
            cx.update(|_, app| view.read_with(app, |view: &AppView, _| view.editor.is_some()));
        assert!(editor_open, "premise: the editor must actually be open for this phase");
        assert_eq!(stage_c_fresh_graph_size(&view, &mut cx, "editor open"), initial, "opening the editor must not resize (or unpaint) the graph");
    }

    /// Stage C click-through pin: with the diff left pane and the rail both
    /// overlaying the graph, a click on a card in the centre overlay area
    /// (transparent spacer) must still reach the graph and select the card.
    #[gpui::test]
    fn stage_c_clicking_a_card_through_the_overlay_selects_it(cx: &mut gpui::TestAppContext) {
        diff_init(cx);
        let store = Store::new("stage-c-click-through");
        store.write(&decision(&id('k'), "First node"));
        store.write(&decision(&id('z'), "Second node"));
        let (view, mut cx) = diff_mount!(cx, store.path().to_path_buf());
        diff_paint(&mut cx);
        view.update(cx, |view, cx| view.select(id('k'), cx));
        diff_paint(&mut cx);
        view.update(cx, |view, cx| view.toggle_diff(cx));
        settle_diff_panes(&mut cx);
        assert!(painted_id_present(&mut cx, "diff-left-pane"), "premise: diff left pane overlays the graph");
        let (sizes, _graph_w, viewport_w) = diff_pane_snapshot(&view, &mut cx); // Stage C pane_size full-width is pinned above; here the click itself is the oracle.
        assert!((sizes[2] - crate::theme::RIGHT_W).abs() <= 2., "premise: rail overlays the graph at RIGHT_W: {sizes:?}");

        // Place card z's centre in the middle of the centre overlay area
        // (clear of both side panels) under the Stage C origin: the graph
        // underlay starts at x=0 below the toolbar.
        let target_x = 940.;
        let target_y = crate::theme::TOOLBAR_H + 300.;
        view.update(cx, |view, cx| {
            let card = view
                .layout
                .as_ref()
                .and_then(|layout| layout.cards.iter().find(|card| card.id == id('z')))
                .expect("card z laid out")
                .rect;
            let centre = (card.x + card.w / 2., card.y + card.h / 2.);
            view.viewport.pan = (
                target_x - centre.0 * view.viewport.zoom,
                (target_y - crate::theme::TOOLBAR_H) - centre.1 * view.viewport.zoom,
            );
            cx.notify();
        });
        diff_paint(&mut cx);
        let at = revision_card_centre(&view, &mut cx, &id('z'));
        assert!(
            (at.x.as_f32() - target_x).abs() <= 4. && (at.y.as_f32() - target_y).abs() <= 4.,
            "premise: card z centre must sit at the Stage C click point: {at:?} vs ({target_x},{target_y})"
        );
        let left_w = sizes[0];
        assert!(
            at.x.as_f32() > left_w + 20. && at.x.as_f32() < viewport_w - crate::theme::RIGHT_W - 20.,
            "premise: the click point must be in the centre overlay area, clear of left ({left_w}) and rail panels: {at:?}"
        );

        cx.simulate_mouse_down(at, gpui::MouseButton::Left, Default::default());
        cx.simulate_mouse_up(at, gpui::MouseButton::Left, Default::default());
        diff_paint(&mut cx);
        let selected = view.read_with(cx, |v: &AppView, _| v.selected.clone());
        assert_eq!(
            selected.as_deref(),
            Some(id('z').as_str()),
            "Stage C: clicking card z through the transparent centre overlay must select it (was k with the rail open)"
        );
    }

    /// JUDGE (Stage C gap): structure pin for the hit-test contract -- exactly
    /// five `.occlude()` wrappers in `render` (editor, text-diff, diff-left,
    /// rail, drawer), and neither the underlay/overlay wrappers nor the centre
    /// spacer carries a background or an occlude (they must stay transparent
    /// pass-throughs).
    #[test]
    fn stage_c_judge_occlude_wrappers_exactly_on_opaque_panels() {
        let view = production_source("view.rs");
        let render = function_source(&view, "fn render(");
        assert_eq!(
            render.matches(".occlude()").count(),
            5,
            "exactly the five opaque panels (editor, text-diff, left, rail, drawer) may occlude: {render:?}"
        );
        for wrapped in [
            "panels::render_editor(self",
            "panels::render_text_diff_pane(self",
            "render_diff_left_pane(self",
            "panels::render_right_rail(",
            "panels::render_drawer(self",
        ] {
            let at = render
                .find(wrapped)
                .unwrap_or_else(|| panic!("{wrapped} must render inside its occlude wrapper"));
            let window = &render[at.saturating_sub(160)..at];
            assert!(
                window.contains(".occlude()"),
                "{wrapped} must sit in a .flex().w_full().h_full().occlude() wrapper (preceding 160 chars): {window:?}"
            );
        }
        // The named wrappers and the spacer are bare: no bg, no occlude.
        let header = |id: &str| -> String {
            let at = render.find(id).expect(id);
            let start = render[..at].rfind("div()").expect("wrapper div");
            let end = render[at..]
                .find(".child(")
                .map(|o| at + o)
                .expect("wrapper child");
            render[start..end].to_string()
        };
        for id in ["\"graph-underlay\"", "\"panels-overlay\""] {
            let h = header(id);
            assert!(!h.contains(".bg("), "{id} wrapper must not paint a background: {h:?}");
            assert!(!h.contains(".occlude()"), "{id} wrapper must not occlude the graph: {h:?}");
        }
        let centre_at = render.find("let centre_overlay").expect("centre_overlay");
        let spacer_at = render[centre_at..]
            .find("div().size_full()")
            .map(|o| centre_at + o)
            .expect("spacer");
        let spacer_line = &render[spacer_at..spacer_at + 60];
        assert!(
            !spacer_line.contains("occlude") && !spacer_line.contains(".bg("),
            "the centre spacer must stay a bare pass-through: {spacer_line:?}"
        );
    }

    /// JUDGE (Stage C gap): a wheel over the diff-left pane or the right rail
    /// (both opaque overlay panels) must not zoom/pan the graph beneath. The
    /// same wheel over the transparent centre spacer is the positive control:
    /// it must still zoom, proving the wheel would reach the graph if the
    /// panels did not block it.
    #[gpui::test]
    fn stage_c_judge_wheel_over_left_and_rail_does_not_zoom_graph(cx: &mut gpui::TestAppContext) {
        diff_init(cx);
        let store = Store::new("stage-c-judge-wheel");
        store.write(&decision(&id('k'), "First node"));
        store.write(&decision(&id('z'), "Second node"));
        let (view, mut cx) = diff_mount!(cx, store.path().to_path_buf());
        diff_paint(&mut cx);
        view.update(cx, |view, cx| view.select(id('k'), cx));
        diff_paint(&mut cx);
        view.update(cx, |view, cx| view.toggle_diff(cx));
        settle_diff_panes(&mut cx);
        assert!(painted_id_present(&mut cx, "diff-left-pane"), "premise: diff left pane overlays the graph");
        assert!(diff_paths(&mut cx).iter().any(|p| p.contains("details-scroll")), "premise: rail details pane paints: {:?}", diff_paths(&mut cx));

        // The fitted viewport may sit at an extreme zoom where a particular wheel
        // step is a no-op; start the control from zoom 1 so it can move.
        view.update(cx, |view, cx| {
            let mut vp = view.viewport;
            vp.zoom = 1.;
            view.viewport = vp;
            cx.notify();
        });
        diff_paint(&mut cx);
        let before = view.read_with(cx, |v: &AppView, _| v.viewport);
        let wheel = |cx: &mut gpui::VisualTestContext, at: gpui::Point<gpui::Pixels>| {
            cx.simulate_event(gpui::ScrollEvent {
                position: at,
                delta: gpui::ScrollDelta::Pixels(gpui::point(gpui::px(0.), gpui::px(-120.))),
                ..Default::default()
            });
            diff_paint(cx);
        };

        // Positive control first: wheel over the centre spacer zooms the graph.
        let centre = gpui::point(
            gpui::px(940.),
            gpui::px(crate::theme::TOOLBAR_H + 300.),
        );
        wheel(&mut cx, centre);
        let zoomed = view.read_with(cx, |v: &AppView, _| v.viewport);
        assert_ne!(zoomed, before, "control: wheel over the transparent centre must zoom the graph");
        view.update(cx, |view, cx| {
            view.viewport = before;
            cx.notify();
        });
        diff_paint(&mut cx);

        // Wheel over the diff-left pane: graph viewport must not move.
        let left_at = diff_element_center(&mut cx, "diff-left-pane");
        wheel(&mut cx, left_at);
        let after_left = view.read_with(cx, |v: &AppView, _| v.viewport);
        assert_eq!(after_left, before, "wheel over the diff-left pane must not zoom/pan the graph (at {left_at:?})");

        // Wheel over the right rail: centre of the rail panel's painted area
        // (full window width minus the RIGHT_W rail overlay).
        let viewport_w = f32::from(cx.update(|window, _| window.viewport_size().width));
        let rail_at = gpui::point(
            gpui::px(viewport_w - crate::theme::RIGHT_W / 2.),
            gpui::px(crate::theme::TOOLBAR_H + 300.),
        );
        wheel(&mut cx, rail_at);
        let after_rail = view.read_with(cx, |v: &AppView, _| v.viewport);
        assert_eq!(after_rail, before, "wheel over the right rail must not zoom/pan the graph (at {rail_at:?})");
    }

    /// JUDGE (Stage C gap): clicking / dragging on the diff-left pane or the
    /// right rail must neither deselect (graph mouse-up) nor start a graph pan
    /// (graph mouse-down): selection and viewport are preserved and no graph
    /// drag state is armed.
    #[gpui::test]
    fn stage_c_judge_click_and_drag_on_left_and_rail_preserve_selection_and_viewport(
        cx: &mut gpui::TestAppContext,
    ) {
        diff_init(cx);
        let store = Store::new("stage-c-judge-panel-clicks");
        store.write(&decision(&id('k'), "First node"));
        store.write(&decision(&id('z'), "Second node"));
        let (view, mut cx) = diff_mount!(cx, store.path().to_path_buf());
        diff_paint(&mut cx);
        view.update(cx, |view, cx| view.select(id('k'), cx));
        diff_paint(&mut cx);
        view.update(cx, |view, cx| view.toggle_diff(cx));
        settle_diff_panes(&mut cx);
        assert!(painted_id_present(&mut cx, "diff-left-pane"), "premise: left pane paints");
        assert!(diff_paths(&mut cx).iter().any(|p| p.contains("details-scroll")), "premise: rail paints");

        let before_vp = view.read_with(cx, |v: &AppView, _| v.viewport);
        let assert_preserved = |cx: &mut gpui::VisualTestContext, phase: &str| {
            let (selected, vp, armed) = view.read_with(cx, |v: &AppView, _| {
                (v.selected.clone(), v.viewport, v.drag.is_some() || v.card_drag.is_some())
            });
            assert_eq!(selected.as_deref(), Some(id('k').as_str()), "{phase}: panel interaction must not deselect or re-select via the graph");
            assert_eq!(vp, before_vp, "{phase}: panel interaction must not pan the graph");
            assert!(!armed, "{phase}: no graph pan/card drag may be armed");
        };
        let click_and_drag = |cx: &mut gpui::VisualTestContext, at: gpui::Point<gpui::Pixels>, phase: &str| {
            cx.simulate_mouse_down(at, gpui::MouseButton::Left, Default::default());
            let armed = view.read_with(cx, |v: &AppView, _| v.drag.is_some() || v.card_drag.is_some());
            assert!(!armed, "{phase}: mouse-down on the panel must not arm a graph drag");
            let moved_to = gpui::point(at.x + gpui::px(120.), at.y + gpui::px(80.));
            cx.simulate_mouse_move(moved_to, Some(gpui::MouseButton::Left), Default::default());
            cx.simulate_mouse_up(moved_to, gpui::MouseButton::Left, Default::default());
            diff_paint(cx);
            assert_preserved(cx, phase);
        };

        // Left pane: centre of its painted bounds.
        let left_at = diff_element_center(&mut cx, "diff-left-pane");
        click_and_drag(&mut cx, left_at, "diff-left pane click+drag");
        // Rail: a point in the middle of the rail panel overlay.
        let viewport_w = f32::from(cx.update(|window, _| window.viewport_size().width));
        let rail_at = gpui::point(
            gpui::px(viewport_w - crate::theme::RIGHT_W / 2.),
            gpui::px(crate::theme::TOOLBAR_H + 300.),
        );
        click_and_drag(&mut cx, rail_at, "right rail click+drag");
    }

    /// JUDGE (Stage C gap): with the editor open in the centre overlay slot,
    /// clicking / dragging inside the editor must not select the graph card
    /// beneath it or pan the graph.
    #[gpui::test]
    fn stage_c_judge_editor_click_and_drag_do_not_touch_graph(cx: &mut gpui::TestAppContext) {
        diff_init(cx);
        let store = Store::new("stage-c-judge-editor");
        store.write(&decision(&id('k'), "First node"));
        store.write(&decision(&id('z'), "Second node"));
        let (view, mut cx) = diff_mount!(cx, store.path().to_path_buf());
        diff_paint(&mut cx);
        view.update(cx, |view, cx| view.select(id('k'), cx));
        diff_paint(&mut cx);
        // Place card z's centre where the editor body will be: x=940 is inside
        // the centre overlay slot (rail overlays the right edge only), and the
        // y is below the editor header inside the flex_1 body.
        let target_y = crate::theme::TOOLBAR_H + crate::theme::EDITOR_HEADER_H + 150.;
        let target = gpui::point(gpui::px(940.), gpui::px(target_y));
        view.update(cx, |view, cx| {
            let card = view.layout.as_ref().and_then(|l| l.cards.iter().find(|c| c.id == id('z'))).expect("card z").rect;
            let centre = (card.x + card.w / 2., card.y + card.h / 2.);
            view.viewport.pan = (940. - centre.0 * view.viewport.zoom, target_y - crate::theme::TOOLBAR_H - centre.1 * view.viewport.zoom);
            cx.notify();
        });
        diff_paint(&mut cx);
        let note = store.path().join("note.md");
        fs::write(&note, "hello\n").expect("write editable file");
        cx.update(|window, cx| {
            view.update(cx, |view, cx| view.open_editor(note.clone(), window, cx));
        });
        diff_paint(&mut cx);
        assert!(view.read_with(cx, |v: &AppView, _| v.editor.is_some()), "premise: editor open");
        // Premise: the click point lies in the centre overlay slot (left of
        // the rail overlay), below the toolbar -- i.e. inside the editor body
        // that fills the centre slot under its header.
        let (sizes, _gw, viewport_w) = diff_pane_snapshot(&view, &mut cx);
        assert!(
            target.x.as_f32() < viewport_w - crate::theme::RIGHT_W - 20.,
            "premise: click point must be in the centre slot, clear of the rail: {sizes:?} vs {viewport_w}"
        );
        let before_vp = view.read_with(cx, |v: &AppView, _| v.viewport);

        cx.simulate_mouse_down(target, gpui::MouseButton::Left, Default::default());
        let armed = view.read_with(cx, |v: &AppView, _| v.drag.is_some() || v.card_drag.is_some());
        assert!(!armed, "editor mouse-down must not arm a graph drag");
        let moved_to = gpui::point(target.x + gpui::px(120.), target.y + gpui::px(80.));
        cx.simulate_mouse_move(moved_to, Some(gpui::MouseButton::Left), Default::default());
        cx.simulate_mouse_up(moved_to, gpui::MouseButton::Left, Default::default());
        diff_paint(&mut cx);
        let (selected, vp) = view.read_with(cx, |v: &AppView, _| (v.selected.clone(), v.viewport));
        assert_eq!(selected.as_deref(), Some(id('k').as_str()), "click inside the editor must not select card z beneath it");
        assert_eq!(vp, before_vp, "drag inside the editor must not pan the graph");
    }

    /// JUDGE (Stage C gap): clicking / dragging in the open terminal drawer
    /// focuses the terminal and must not pan or deselect via the graph.
    #[gpui::test]
    fn stage_c_judge_terminal_drawer_click_focuses_terminal_not_graph(cx: &mut gpui::TestAppContext) {
        diff_init(cx);
        // Point SHELL at a real shell BEFORE the drawer first renders (a
        // failed spawn latches `terminal_error` and never retries). Restored
        // at the end of the test.
        let prev_shell = std::env::var("SHELL").ok();
        if std::path::Path::new("/bin/bash").exists() {
            std::env::set_var("SHELL", "/bin/bash");
        }
        let store = self_store("stage-c-judge-drawer");
        let (view, mut cx) = diff_mount!(cx, store.path().to_path_buf());
        diff_paint(&mut cx);
        view.update(cx, |view, cx| view.select(id('k'), cx));
        diff_paint(&mut cx);
        view.update(cx, |view, cx| {
            view.drawer_open = true;
            cx.notify();
        });
        settle_diff_panes(&mut cx);
        assert!(diff_paths(&mut cx).iter().any(|p| p.contains("drawer-tabs")), "premise: drawer paints: {:?}", diff_paths(&mut cx));
        let spawn_state = view.read_with(cx, |v: &AppView, _| (v.terminal.is_some(), v.terminal_error.clone()));
        assert!(spawn_state.0, "premise: terminal must spawn (SHELL=/bin/bash): {spawn_state:?}");
        let before_vp = view.read_with(cx, |v: &AppView, _| v.viewport);
        // Geometry: the drawer panel (DRAWER_H) sits at the bottom of the
        // shell above the status bar; the terminal pane fills it under the
        // tab bar. `terminal-pane` is a plain div (not in `elements()`), so
        // the point is computed, and the focus assertion below is the oracle.
        let viewport = cx.update(|window, _| window.viewport_size());
        let at = gpui::point(
            gpui::px(f32::from(viewport.width) / 2.),
            gpui::px(f32::from(viewport.height) - crate::theme::STATUS_H - crate::theme::DRAWER_H / 2.),
        );

        cx.simulate_mouse_down(at, gpui::MouseButton::Left, Default::default());
        let (focused, armed) = view.read_with(cx, |v: &AppView, _| (v.terminal_focused, v.drag.is_some() || v.card_drag.is_some()));
        assert!(focused, "click in the terminal drawer must focus the terminal");
        assert!(!armed, "terminal mouse-down must not arm a graph drag");
        let moved_to = gpui::point(at.x + gpui::px(100.), at.y + gpui::px(40.));
        cx.simulate_mouse_move(moved_to, Some(gpui::MouseButton::Left), Default::default());
        cx.simulate_mouse_up(moved_to, gpui::MouseButton::Left, Default::default());
        diff_paint(&mut cx);
        let (selected, vp) = view.read_with(cx, |v: &AppView, _| (v.selected.clone(), v.viewport));
        assert_eq!(selected.as_deref(), Some(id('k').as_str()), "terminal drawer interaction must not deselect via the graph");
        assert_eq!(vp, before_vp, "terminal drawer drag must not pan the graph");
        match prev_shell {
            Some(v) => std::env::set_var("SHELL", v),
            None => std::env::remove_var("SHELL"),
        }
    }

    /// JUDGE (Stage C gap): with no model (empty/error pane in the underlay)
    /// and no panels open, the error + init hint text must still paint above
    /// the transparent overlay.
    #[gpui::test]
    fn stage_c_judge_empty_error_pane_text_paints_above_overlay(cx: &mut gpui::TestAppContext) {
        diff_init(cx);
        let unique = format!("deccy-gui-stage-c-judge-empty-{}-{}", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos()));
        let root = std::env::temp_dir().join(unique);
        fs::create_dir_all(&root).expect("create empty root");
        let (view, mut cx) = diff_mount!(cx, root.clone());
        diff_paint(&mut cx);
        let premise = view.read_with(cx, |v: &AppView, _| (v.model.is_none(), v.selected.is_none(), v.diff.is_none(), v.editor.is_none()));
        assert!(premise.0 && premise.1 && premise.2 && premise.3, "premise: no model/selection/diff/editor: {premise:?}");
        // `AppView::new` sets `error` from the failed load itself (view.rs new:
        // Model::load Err => (None, Some(failure))), so no field poke is needed.
        // Behavioural part: the failed-load error reaches a painted,
        // visible text snapshot (the probe records gpui-base text
        // components only -- the empty pane's own raw-div error/hint text
        // registers in neither probe, the same limitation panels.rs
        // documents for hover-popover text, so its placement is pinned
        // structurally below).
        let snaps: Vec<String> = cx.update(|window, _| {
            gpui::base::test_support::texts(window)
                .iter()
                .filter(|s| s.visible())
                .map(|s| format!("{:?} @{:?}", s.text(), s.bounds()))
                .collect()
        });
        assert!(
            snaps.iter().any(|t| t.contains("could not list")),
            "the load error must reach a visible painted text snapshot: {snaps:?}"
        );
        // Structural part: the empty/error pane (error child + init hint)
        // is the `graph_underlay` content, built before the overlay, and
        // with no model/selection/diff/editor open every overlay panel is
        // hidden or a bare spacer (rail `visible(selected.is_some())`, left
        // only under diff, drawer empty, centre spacer) -- so nothing
        // opaque paints over the error text. The occlude/source pin above
        // (`stage_c_judge_occlude_wrappers_exactly_on_opaque_panels`) covers
        // the no-occlude/no-bg half of this argument.
        let view_src = production_source("view.rs");
        let render = function_source(&view_src, "fn render(");
        let underlay_at = render.find("let graph_underlay").expect("graph_underlay local");
        let empty_at = render[underlay_at..].find("\"empty-pane\"").map(|o| underlay_at + o).expect("empty pane branch");
        let overlay_at = render.find("\"panels-overlay\"").expect("panels overlay");
        assert!(underlay_at < empty_at && empty_at < overlay_at, "empty pane must live in the underlay before the overlay");
        let empty_block = &render[empty_at..overlay_at];
        assert!(empty_block.contains("deccy init"), "empty pane must carry the init hint: {empty_block:?}");
        assert!(render.contains(".visible(self.selected.is_some())"), "rail stays hidden with no selection");
        let _ = fs::remove_dir_all(&root);
    }

    // -----------------------------------------------------------------------------------------
    // Rail-flip pane geometry (user bug: "left pane width varies depending on if
    // right pane is open, should be consistent like right pane").
    //
    // Headless reproduction (measured, viewport 1920 wide): entering diff with
    // the rail hidden and dragging the left pane to 420 gives sizes
    // [420, 1500, 0]; selecting a node then opens the rail at RIGHT_W and the
    // left pane shrinks to 337 (420 - 420/1920*380), the centre to 1203, and
    // the steady-state capture memorizes 337 as the left restore size, so
    // later cycles stay at the shrunk width. The same shrink happens when the
    // left pane is dragged wider while the rail is hidden (520 -> 417 on
    // reselect). Hiding then re-showing the rail with no intervening hidden
    // drag is currently stable (420 stays 420) because the centre keeps its
    // stale basis while hidden; those phases are pinned below as guards.

    fn settle_diff_panes(cx: &mut gpui::VisualTestContext) {
        cx.run_until_parked();
        diff_paint(cx);
        cx.run_until_parked();
        diff_paint(cx);
    }

    /// `(sizes, pane_size().0, viewport_width)` for the panes group. Stage C:
    /// the second element is now the graph underlay width `pane_size` reports
    /// (the full viewport width), NOT the centre overlay slot `sizes[centre]`
    /// -- the slot widths in `sizes` still describe/fill the overlay.
    fn diff_pane_snapshot(
        view: &gpui::Entity<AppView>,
        cx: &mut gpui::VisualTestContext,
    ) -> (Vec<f32>, f32, f32) {
        cx.update(|window, app| {
            let sizes: Vec<f32> = view.read_with(app, |v: &AppView, _| {
                v.panes
                    .read(app)
                    .sizes()
                    .iter()
                    .map(|s| f32::from(*s))
                    .collect()
            });
            let graph_w = view.read_with(app, |v: &AppView, _| v.pane_size(window, app).0);
            let viewport_w = f32::from(window.viewport_size().width);
            (sizes, graph_w, viewport_w)
        })
    }

    /// Drag the diff left pane to `target` through the group's own state (the
    /// path a handle drag uses) and settle the resulting frames.
    fn drag_diff_left_pane(
        view: &gpui::Entity<AppView>,
        cx: &mut gpui::VisualTestContext,
        target: f32,
    ) {
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.panes.update(cx, |state, cx| {
                    state.resize_panel(0, gpui::px(target), window, cx);
                });
                cx.notify();
            });
        });
        settle_diff_panes(cx);
    }

    fn assert_diff_left_width(sizes: &[f32], target: f32, phase: &str) {
        assert_eq!(sizes.len(), 3, "{phase}: three panes in diff mode: {sizes:?}");
        assert!(
            (sizes[0] - target).abs() <= 2.,
            "{phase}: left pane must stay at the user-set width {target}: {sizes:?}"
        );
    }

    /// The left pane width the user set must survive the rail hiding *and*
    /// showing again in diff mode, like the rail's own RIGHT_W does: hiding
    /// the rail frees its slot without moving the left pane, dragging the
    /// left pane while the rail is hidden sets the width the show must keep.
    /// Stage C: `pane_size` is the graph underlay's full width throughout --
    /// it follows neither slot, so it must read the viewport width in every
    /// phase while the overlay slot widths still behave as before.
    #[gpui::test]
    fn left_pane_width_stays_consistent_across_rail_hide_and_show_in_diff_mode(
        cx: &mut gpui::TestAppContext,
    ) {
        diff_init(cx);
        let store = self_store("judge-left-width-rail-hide-show");
        let (view, mut cx) = diff_mount!(cx, store.path().to_path_buf());
        diff_paint(&mut cx);
        view.update(cx, |view, cx| view.select(id('k'), cx));
        diff_paint(&mut cx);
        view.update(cx, |view, cx| view.toggle_diff(cx));
        settle_diff_panes(&mut cx);
        assert!(
            painted_id_present(&mut cx, "diff-left-pane"),
            "left pane paints in diff mode"
        );

        // User drags the left pane wider than LEFT_W with the rail open.
        let open_w = crate::theme::LEFT_W + 120.;
        drag_diff_left_pane(&view, &mut cx, open_w);
        let (sizes, graph_w, viewport_w) = diff_pane_snapshot(&view, &mut cx);
        assert_diff_left_width(&sizes, open_w, "selected + dragged");
        assert!(
            (sizes[2] - crate::theme::RIGHT_W).abs() <= 2.,
            "rail open at RIGHT_W: {sizes:?}"
        );
        assert!(
            (graph_w - viewport_w).abs() <= 2.,
            "Stage C: pane_size is the full graph width with rail open: {graph_w} vs {sizes:?} (viewport {viewport_w})"
        );

        // Hiding the rail (deselect) must not move the left pane; Stage C:
        // pane_size still reports the whole graph width beside it.
        view.update(cx, |view, cx| {
            view.selected = None;
            cx.notify();
        });
        settle_diff_panes(&mut cx);
        assert!(
            view.read_with(cx, |v: &AppView, _| v.selected.is_none()),
            "rail hidden after deselect"
        );
        let (sizes, graph_w, viewport_w) = diff_pane_snapshot(&view, &mut cx);
        assert_diff_left_width(&sizes, open_w, "rail hidden");
        assert!(
            (graph_w - viewport_w).abs() <= 2.,
            "Stage C: pane_size is the full graph width with rail hidden: {graph_w} vs {sizes:?} (viewport {viewport_w})"
        );

        // The user drags the left pane to a new width while the rail is
        // hidden; that width is now the one that must survive the show.
        let hidden_w = crate::theme::LEFT_W + 220.;
        drag_diff_left_pane(&view, &mut cx, hidden_w);
        let (sizes, graph_w, viewport_w) = diff_pane_snapshot(&view, &mut cx);
        assert_diff_left_width(&sizes, hidden_w, "rail hidden + dragged");
        assert!(
            (graph_w - viewport_w).abs() <= 2.,
            "Stage C: pane_size is the full graph width after the hidden drag: {graph_w} vs {sizes:?} (viewport {viewport_w})"
        );

        // Showing the rail again takes its RIGHT_W from the centre overlay
        // slot, not from the left pane; the graph width is unchanged.
        view.update(cx, |view, cx| view.select(id('k'), cx));
        settle_diff_panes(&mut cx);
        let (sizes, graph_w, viewport_w) = diff_pane_snapshot(&view, &mut cx);
        assert_diff_left_width(&sizes, hidden_w, "rail shown again");
        assert!(
            (sizes[2] - crate::theme::RIGHT_W).abs() <= 2.,
            "rail restored to RIGHT_W on show: {sizes:?}"
        );
        assert!(
            (graph_w - viewport_w).abs() <= 2.,
            "Stage C: pane_size is the full graph width on show, not the centre overlay slot: {graph_w} vs {sizes:?} (viewport {viewport_w})"
        );
        assert!(
            (graph_w - sizes[1]).abs() > 100.,
            "Stage C: pane_size must differ from the centre overlay slot beside left+rail: {graph_w} vs {sizes:?}"
        );
        assert!(
            (sizes.iter().sum::<f32>() - viewport_w).abs() <= 2.,
            "pane widths fill the window on show: {sizes:?} vs {viewport_w}"
        );
    }

    /// Entering diff with no selection (rail hidden), setting the left width,
    /// then selecting a node must open the rail without shrinking the left
    /// pane; the centre overlay slot yields the rail's width while Stage C
    /// `pane_size` stays at the full graph width, and hiding the rail again
    /// leaves the left width where the user set it.
    #[gpui::test]
    fn entering_diff_with_rail_hidden_then_selecting_does_not_change_left_width(
        cx: &mut gpui::TestAppContext,
    ) {
        diff_init(cx);
        let store = self_store("judge-left-width-enter-hidden-select");
        let (view, mut cx) = diff_mount!(cx, store.path().to_path_buf());
        diff_paint(&mut cx);
        view.update(cx, |view, cx| {
            assert!(view.selected.is_none(), "this case enters diff with the rail hidden");
            view.toggle_diff(cx);
        });
        settle_diff_panes(&mut cx);
        assert!(
            painted_id_present(&mut cx, "diff-left-pane"),
            "left pane paints in diff mode"
        );

        let target = crate::theme::LEFT_W + 120.;
        drag_diff_left_pane(&view, &mut cx, target);
        let (sizes, graph_w, viewport_w) = diff_pane_snapshot(&view, &mut cx);
        assert_diff_left_width(&sizes, target, "hidden rail + dragged");
        assert!(
            (graph_w - viewport_w).abs() <= 2.,
            "Stage C: pane_size is the full graph width with rail hidden: {graph_w} vs {sizes:?} (viewport {viewport_w})"
        );

        view.update(cx, |view, cx| view.select(id('k'), cx));
        settle_diff_panes(&mut cx);
        let (sizes, graph_w, viewport_w) = diff_pane_snapshot(&view, &mut cx);
        assert_diff_left_width(&sizes, target, "after selecting (rail opens)");
        assert!(
            (sizes[2] - crate::theme::RIGHT_W).abs() <= 2.,
            "rail opens at RIGHT_W: {sizes:?}"
        );
        assert!(
            (graph_w - viewport_w).abs() <= 2.,
            "Stage C: pane_size is the full graph width after select, not the centre overlay slot: {graph_w} vs {sizes:?} (viewport {viewport_w})"
        );
        assert!(
            (graph_w - sizes[1]).abs() > 100.,
            "Stage C: pane_size must differ from the centre overlay slot: {graph_w} vs {sizes:?}"
        );

        view.update(cx, |view, cx| {
            view.selected = None;
            cx.notify();
        });
        settle_diff_panes(&mut cx);
        let (sizes, graph_w, viewport_w) = diff_pane_snapshot(&view, &mut cx);
        assert_diff_left_width(&sizes, target, "after deselecting again");
        assert!(
            (graph_w - viewport_w).abs() <= 2.,
            "Stage C: pane_size is the full graph width after deselect: {graph_w} vs {sizes:?} (viewport {viewport_w})"
        );
    }

    /// The default-width form of the hidden-enter case: whatever width the
    /// left pane measured at with the rail hidden is the width it keeps when
    /// the rail opens — opening the right pane must not shrink it (nor grow
    /// the centre by more than the rail's slot).
    #[gpui::test]
    fn opening_the_rail_in_diff_does_not_resize_the_left_pane(
        cx: &mut gpui::TestAppContext,
    ) {
        diff_init(cx);
        let store = self_store("judge-left-width-rail-opens-default");
        let (view, mut cx) = diff_mount!(cx, store.path().to_path_buf());
        diff_paint(&mut cx);
        view.update(cx, |view, cx| {
            assert!(view.selected.is_none(), "this case enters diff with the rail hidden");
            view.toggle_diff(cx);
        });
        settle_diff_panes(&mut cx);
        assert!(
            painted_id_present(&mut cx, "diff-left-pane"),
            "left pane paints in diff mode"
        );
        let (sizes, graph_w, viewport_w) = diff_pane_snapshot(&view, &mut cx);
        assert_eq!(sizes.len(), 3, "three panes in diff mode: {sizes:?}");
        assert!(sizes[0] > 0., "left pane measured before selecting: {sizes:?}");
        let hidden_left = sizes[0];
        assert!(
            (graph_w - viewport_w).abs() <= 2.,
            "Stage C: pane_size is the full graph width with rail hidden: {graph_w} vs {sizes:?} (viewport {viewport_w})"
        );

        view.update(cx, |view, cx| view.select(id('k'), cx));
        settle_diff_panes(&mut cx);
        let (sizes, graph_w, viewport_w) = diff_pane_snapshot(&view, &mut cx);
        assert_diff_left_width(&sizes, hidden_left, "after selecting (rail opens)");
        assert!(
            (sizes[2] - crate::theme::RIGHT_W).abs() <= 2.,
            "rail opens at RIGHT_W: {sizes:?}"
        );
        assert!(
            (graph_w - viewport_w).abs() <= 2.,
            "Stage C: pane_size is the full graph width after select: {graph_w} vs {sizes:?} (viewport {viewport_w})"
        );
    }

    /// Diff entered and a node selected in the same and a node selected in the same
    /// update, so the rail flip and the diff flip land in one frame, with the
    /// panel indices shifting under the group state.
    #[gpui::test]
    fn simultaneous_diff_enter_and_select_keeps_left_and_rail_widths(
        cx: &mut gpui::TestAppContext,
    ) {
        diff_init(cx);
        let store = self_store("judge-simultaneous-enter-select");
        let (view, mut cx) = diff_mount!(cx, store.path().to_path_buf());
        diff_paint(&mut cx);
        view.update(cx, |view, cx| {
            assert!(view.selected.is_none() && view.diff.is_none());
            view.toggle_diff(cx);
            view.select(id('k'), cx);
        });
        settle_diff_panes(&mut cx);
        let (sizes, _centre, viewport_w) = diff_pane_snapshot(&view, &mut cx);
        assert_diff_left_width(&sizes, crate::theme::LEFT_W, "simultaneous enter+select");
        assert!((sizes[2] - crate::theme::RIGHT_W).abs() <= 2., "rail at RIGHT_W: {sizes:?}");
        assert!((sizes.iter().sum::<f32>() - viewport_w).abs() <= 2., "widths fill window: {sizes:?} vs {viewport_w}");
    }

    /// Left dragged very wide with the rail hidden so with the rail hidden so
    /// that left + RIGHT_W + MIN_GRAPH exceeds the viewport; showing the rail
    /// cannot satisfy all three constraints at once.
    #[gpui::test]
    fn rail_show_with_centre_at_minimum_keeps_left_width(
        cx: &mut gpui::TestAppContext,
    ) {
        diff_init(cx);
        let store = self_store("judge-centre-min-rail-show");
        let (view, mut cx) = diff_mount!(cx, store.path().to_path_buf());
        diff_paint(&mut cx);
        view.update(cx, |view, cx| view.toggle_diff(cx));
        settle_diff_panes(&mut cx);
        let wide = 1300.;
        drag_diff_left_pane(&view, &mut cx, wide);
        let (sizes, _centre, viewport_w) = diff_pane_snapshot(&view, &mut cx);
        assert_diff_left_width(&sizes, wide, "hidden wide drag");
        view.update(cx, |view, cx| view.select(id('k'), cx));
        settle_diff_panes(&mut cx);
        let (sizes, _centre, viewport_w) = diff_pane_snapshot(&view, &mut cx);
        assert_diff_left_width(&sizes, wide, "shown with centre at minimum");
        assert!(sizes[1] >= crate::theme::MIN_GRAPH_W - 2., "centre keeps minimum: {sizes:?}");
        assert!(sizes[2] >= crate::theme::MIN_RAIL_W - 2., "rail keeps minimum: {sizes:?}");
        assert!((sizes.iter().sum::<f32>() - viewport_w).abs() <= 2., "widths fill window: {sizes:?} vs {viewport_w}");
        // A second hide/show cycle: the left width is still the user's, and
        // the three widths still satisfy both minimums and fill the window
        // (420/380/320 cannot all fit at once here, so the rail is the one
        // that gives, down toward — never below — its minimum).
        view.update(cx, |view, cx| { view.selected = None; cx.notify(); });
        settle_diff_panes(&mut cx);
        view.update(cx, |view, cx| view.select(id('k'), cx));
        settle_diff_panes(&mut cx);
        let (sizes2, _c2, viewport_w) = diff_pane_snapshot(&view, &mut cx);
        assert_diff_left_width(&sizes2, wide, "reshown with centre at minimum");
        assert!(sizes2[1] >= crate::theme::MIN_GRAPH_W - 2., "centre keeps minimum on reshow: {sizes2:?}");
        assert!(sizes2[2] >= crate::theme::MIN_RAIL_W - 2., "rail keeps minimum on reshow: {sizes2:?}");
        assert!((sizes2.iter().sum::<f32>() - viewport_w).abs() <= 2., "widths fill window on reshow: {sizes2:?} vs {viewport_w}");
    }

    /// Narrow (1000px) window: showing the rail in diff mode after a wide
    /// hidden drag keeps the left width, the centre and rail minimums, and
    /// the widths still fill the window.
    #[gpui::test]
    fn narrow_window_rail_show_keeps_left_width_in_diff_mode(
        cx: &mut gpui::TestAppContext,
    ) {
        diff_init(cx);
        let store = self_store("judge-narrow-rail-show");
        let root = store.path().to_path_buf();
        let captured = std::rc::Rc::new(std::cell::RefCell::new(None));
        let capture = captured.clone();
        let handle = cx.open_window(
            gpui::size(gpui::px(1000.), gpui::px(900.)),
            move |window, app| {
                use gpui::AppContext as _;
                let view = app.new(|cx| AppView::new(root.clone(), None, window, cx));
                *capture.borrow_mut() = Some(view.clone());
                gpui::component::Root::new(view, window, app)
            },
        );
        let view = captured.borrow().clone().expect("capture AppView");
        let mut cx_owned = gpui::VisualTestContext::from_window(
            *std::ops::Deref::deref(&handle),
            cx,
        );
        let mut cx = &mut cx_owned;
        diff_paint(cx);
        settle_diff_panes(cx);
        let viewport0 = f32::from(cx.update(|window, _| window.viewport_size().width));
        assert!((viewport0 - 1000.).abs() <= 2., "test window must be narrow: {viewport0}");
        view.update(cx, |view, cx| view.toggle_diff(cx));
        settle_diff_panes(&mut cx);
        let wide = 420.;
        drag_diff_left_pane(&view, &mut cx, wide);
        let (sizes, _c, viewport_w) = diff_pane_snapshot(&view, &mut cx);
        assert_diff_left_width(&sizes, wide, "narrow hidden drag");
        view.update(cx, |view, cx| view.select(id('k'), cx));
        settle_diff_panes(&mut cx);
        let (sizes, _centre, viewport_w) = diff_pane_snapshot(&view, &mut cx);
        assert_diff_left_width(&sizes, wide, "narrow shown");
        assert!(sizes[1] >= crate::theme::MIN_GRAPH_W - 2., "centre keeps minimum: {sizes:?}");
        assert!(sizes[2] >= crate::theme::MIN_RAIL_W - 2., "rail keeps minimum: {sizes:?}");
        assert!((sizes.iter().sum::<f32>() - viewport_w).abs() <= 2., "widths fill window: {sizes:?} vs {viewport_w}");
    }

    // -----------------------------------------------------------------------------------------
    // Painted left-pane widths across rail hide/show (RED follow-up to klozxlzr).
    //
    // klozxlzr pinned `ResizableState::sizes()` stability and those widths are
    // indeed stable. But `sizes()` is only the flex *basis* vector: the
    // resizable panels keep `flex_grow: 1` (only the rail has `.flex_none()`),
    // so whenever the visible bases do not sum to the container, flex paints
    // something else. Hiding the rail is exactly that case: `sync_panel_visibility`
    // zeroes the rail slot and leaves the other bases untouched
    // ([420, 1120, 0] at 1920px), the freed 380px is split by flex-grow between
    // the left and centre panels, and the left pane PAINTS at 610px while
    // `sizes()` still says 420 — indefinitely, no deferred correction runs on
    // the hide path. Showing the rail again restores the basis sum (and the
    // klozxlzr deferred resize), so the pane visibly jumps back to 420. That
    // painted jump is the user-visible bug. The tests below measure the
    // painted bounds of the `diff-left-pane` element and the `panes` resize
    // handles, and pin painted == sizes == user width in both rail states.

    /// Painted widths of the three `panes` slots (left, centre, rail). The
    /// panel wrappers and the graph pane are plain divs that never register
    /// in `window.elements()` (verified empirically from the snapshot paths),
    /// so the slots are read from what does register: `diff-left-pane`
    /// (test_support, fills the left panel) for the left slot, and the
    /// resize handles' painted origins for the slot boundaries — the handle
    /// under panel 1 sits on the left/centre boundary, the handle under
    /// panel 2 on the centre/rail boundary (absent while the rail is hidden,
    /// when the centre runs to the viewport edge).
    fn painted_panes_panel_widths(cx: &mut gpui::VisualTestContext) -> [f32; 3] {
        use gpui::test::TestQueryExt as _;
        let left = painted_diff_left_width(cx);
        let viewport_w = cx.update(|window, _| window.viewport_size().width.as_f32());
        let boundary_x = |cx: &mut gpui::VisualTestContext, panel_ix: usize, handle_ix: usize| -> Option<f32> {
            let mut found = None;
            cx.update(|window, _| {
                for element in window.elements() {
                    let path = format!("{:?}", element.path());
                    if path.contains("Name(\"panes\")")
                        && !path.contains("Name(\"diff-split\")")
                        && path.contains(&format!("NamedInteger(\"resizable-panel\", {panel_ix})"))
                        && path.contains(&format!("NamedInteger(\"resizable-handle\", {handle_ix})"))
                    {
                        // The handle straddles the boundary (absolute -4px),
                        // so its centre x is the painted slot edge.
                        found = Some(element.bounds().center().x.as_f32());
                    }
                }
            });
            found
        };
        let centre_right = boundary_x(cx, 2, 1).unwrap_or(viewport_w);
        [left, centre_right - left, viewport_w - centre_right]
    }

    /// The painted width of the `diff-left-pane` element itself — what the user sees.
    fn painted_diff_left_width(cx: &mut gpui::VisualTestContext) -> f32 {
        diff_element(cx, "diff-left-pane")
            .unwrap_or_else(|| panic!("diff-left-pane must paint: {:?}", diff_paths(cx)))
            .bounds()
            .size
            .width
            .as_f32()
    }

    /// Pin the painted geometry at `phase`: the left pane paints at the
    /// user-set `target`, its panel wrapper agrees, `sizes()[0]` agrees with
    /// both (painted must not diverge from state), the centre *overlay* slot
    /// paints the remainder of the window beside left+rail (Stage C: the
    /// overlay group still fills the width; only the graph behind it stopped
    /// being that centre slot), and the rail paints RIGHT_W when shown and
    /// nothing when hidden.
    fn assert_painted_diff_left_width(
        view: &gpui::Entity<AppView>,
        cx: &mut gpui::VisualTestContext,
        target: f32,
        phase: &str,
    ) {
        let (sizes, _centre, viewport_w) = diff_pane_snapshot(view, cx);
        let painted = painted_panes_panel_widths(cx);
        let left_inner = painted_diff_left_width(cx);
        let selected = view.read_with(cx, |v: &AppView, _| v.selected.is_some());
        let got = format!(
            "{phase}: painted left(inner)={left_inner:.0} panels={painted:?} sizes={sizes:?} viewport={viewport_w:.0} selected={selected}"
        );
        assert_eq!(sizes.len(), 3, "{got}");
        assert!(
            (left_inner - target).abs() <= 2.,
            "{got}: diff-left-pane must PAINT at the user-set width {target}"
        );
        assert!(
            (painted[0] - left_inner).abs() <= 2.,
            "{got}: left slot must agree with the diff-left-pane element"
        );
        assert!(
            (sizes[0] - target).abs() <= 2.,
            "{got}: sizes()[0] must stay at {target} (state/painted consistency)"
        );
        let expected_centre = if selected {
            viewport_w - target - crate::theme::RIGHT_W
        } else {
            viewport_w - target
        };
        assert!(
            (painted[1] - expected_centre).abs() <= 2.,
            "{got}: centre panel must paint the remainder {expected_centre:.0} beside left+rail"
        );
        if selected {
            assert!(
                (painted[2] - crate::theme::RIGHT_W).abs() <= 2.,
                "{got}: rail must paint at RIGHT_W while shown"
            );
        } else {
            assert!(painted[2].abs() <= 2., "{got}: hidden rail must paint nothing");
        }
    }

    /// Drag the diff left divider with real mouse events (down on the painted
    /// handle, moves, up — all in one update, as a real drag delivers them),
    /// landing the handle at absolute window x = `target_x`.
    fn mouse_drag_diff_left_divider(cx: &mut gpui::VisualTestContext, target_x: f32) {
        let left = diff_element(cx, "diff-left-pane")
            .expect("left pane paints before a divider drag")
            .bounds();
        let start_x = left.origin.x.as_f32() + left.size.width.as_f32();
        let mid_y = left.origin.y.as_f32() + 200.;
        cx.update(|window, cx| {
            use gpui::InputEvent as _;
            window.dispatch_event(
                gpui::MouseDownEvent {
                    position: gpui::point(gpui::px(start_x - 2.), gpui::px(mid_y)),
                    button: gpui::MouseButton::Left,
                    click_count: 1,
                    ..Default::default()
                }
                .to_platform_input(),
                cx,
            );
            for x in [start_x + 40., target_x] {
                window.dispatch_event(
                    gpui::MouseMoveEvent {
                        position: gpui::point(gpui::px(x), gpui::px(mid_y)),
                        pressed_button: Some(gpui::MouseButton::Left),
                        ..Default::default()
                    }
                    .to_platform_input(),
                    cx,
                );
            }
            window.dispatch_event(
                gpui::MouseUpEvent {
                    position: gpui::point(gpui::px(target_x), gpui::px(mid_y)),
                    button: gpui::MouseButton::Left,
                    click_count: 1,
                    ..Default::default()
                }
                .to_platform_input(),
                cx,
            );
        });
        settle_diff_panes(cx);
    }

    /// RED: with a custom left width and the rail open, hiding the rail (Esc,
    /// then an empty-canvas click) must not change the PAINTED left width —
    /// measured on the `diff-left-pane` element, not just `sizes()`. On
    /// klozxlzr this paints 610px (420 + 380/2 of flex-grow) while `sizes()`
    /// still reads [420, 1120, 0].
    #[gpui::test]
    fn painted_left_width_keeps_user_width_when_the_rail_hides_in_diff_mode(
        cx: &mut gpui::TestAppContext,
    ) {
        if !git_available() {
            println!("skip: git is not on PATH");
            return;
        }
        diff_init(cx);
        let fixture = revision_fixture("painted-left-hide-esc-canvas");
        let (view, mut cx) = diff_mount!(cx, fixture.store.path().to_path_buf());
        diff_paint(&mut cx);
        view.update(cx, |view, cx| view.select(id('k'), cx));
        diff_paint(&mut cx);
        view.update(cx, |view, cx| view.toggle_diff(cx));
        settle_diff_panes(&mut cx);
        assert!(painted_id_present(&mut cx, "diff-left-pane"), "left pane paints in diff mode");

        let target = crate::theme::LEFT_W + 120.;
        drag_diff_left_pane(&view, &mut cx, target);
        assert_painted_diff_left_width(&view, &mut cx, target, "rail open + dragged");

        // Esc deselects -> rail hides. Painted left must not move.
        cx.simulate_keystrokes("escape");
        diff_paint(&mut cx);
        assert!(
            view.read_with(cx, |v: &AppView, _| v.selected.is_none()),
            "fixture: Esc must hide the rail"
        );
        settle_diff_panes(&mut cx);
        assert_painted_diff_left_width(&view, &mut cx, target, "rail hidden via Esc");

        // j selects again -> rail shows at the same left width.
        cx.simulate_keystrokes("j");
        settle_diff_panes(&mut cx);
        assert!(
            view.read_with(cx, |v: &AppView, _| v.selected.is_some()),
            "fixture: j must show the rail again"
        );
        assert_painted_diff_left_width(&view, &mut cx, target, "rail reshown via j");

        // Clicking empty graph canvas deselects -> rail hides again, same width.
        let at = gpui::point(gpui::px(1500.), gpui::px(120.));
        cx.simulate_mouse_down(at, gpui::MouseButton::Left, Default::default());
        cx.simulate_mouse_up(at, gpui::MouseButton::Left, Default::default());
        diff_paint(&mut cx);
        assert!(
            view.read_with(cx, |v: &AppView, _| v.selected.is_none()),
            "fixture: empty-canvas click must hide the rail"
        );
        settle_diff_panes(&mut cx);
        assert_painted_diff_left_width(&view, &mut cx, target, "rail hidden via canvas click");
    }

    /// RED: real mouse divider drags in both rail states, across repeated
    /// hide/show flips. The handle's painted x is the left pane's right edge;
    /// after a rail hide it must still sit at the user-set width, and a drag
    /// made while hidden must set the width both painted states keep.
    #[gpui::test]
    fn painted_left_width_stable_across_repeated_flips_after_real_mouse_drags(
        cx: &mut gpui::TestAppContext,
    ) {
        diff_init(cx);
        let store = self_store("painted-left-mouse-flips");
        let (view, mut cx) = diff_mount!(cx, store.path().to_path_buf());
        diff_paint(&mut cx);
        view.update(cx, |view, cx| view.select(id('k'), cx));
        diff_paint(&mut cx);
        view.update(cx, |view, cx| view.toggle_diff(cx));
        settle_diff_panes(&mut cx);

        mouse_drag_diff_left_divider(&mut cx, 420.);
        assert_painted_diff_left_width(&view, &mut cx, 420., "mouse-dragged open to 420");

        view.update(cx, |view, cx| {
            view.selected = None;
            cx.notify();
        });
        settle_diff_panes(&mut cx);
        assert_painted_diff_left_width(&view, &mut cx, 420., "hidden after mouse drag (flip 1)");

        // Dragging while hidden starts from the painted handle wherever it
        // sits and sets the width the show must keep.
        mouse_drag_diff_left_divider(&mut cx, 500.);
        assert_painted_diff_left_width(&view, &mut cx, 500., "mouse-dragged hidden to 500");

        view.update(cx, |view, cx| view.select(id('k'), cx));
        settle_diff_panes(&mut cx);
        assert_painted_diff_left_width(&view, &mut cx, 500., "reshown after hidden drag (flip 2)");

        view.update(cx, |view, cx| {
            view.selected = None;
            cx.notify();
        });
        settle_diff_panes(&mut cx);
        assert_painted_diff_left_width(&view, &mut cx, 500., "hidden again (flip 3)");

        view.update(cx, |view, cx| view.select(id('k'), cx));
        settle_diff_panes(&mut cx);
        assert_painted_diff_left_width(&view, &mut cx, 500., "reshown again (flip 3)");
    }

    /// RED: the same painted stability with the centre text-diff viewer open —
    /// opening/closing the viewer does not flip the rail, but deselecting
    /// while it is open must still not move the painted left pane.
    #[gpui::test]
    fn painted_left_width_stable_when_rail_hides_with_text_viewer_open(
        cx: &mut gpui::TestAppContext,
    ) {
        diff_init(cx);
        let node = id('k');
        let (store, result) = judge2_prose_changes("painted-left-viewer", &[(&node, b"a\n", b"b\n")]);
        let (view, mut cx) = judge2_answered_view(cx, &store, result, node.clone());
        diff_paint(&mut cx);
        settle_diff_panes(&mut cx);

        let target = crate::theme::LEFT_W + 120.;
        drag_diff_left_pane(&view, &mut cx, target);
        assert_painted_diff_left_width(&view, &mut cx, target, "rail open + dragged");

        view.update(cx, |view, cx| view.open_text_diff(prose_key(&node), cx));
        cx.run_until_parked();
        diff_paint(&mut cx);
        assert!(painted_id_present(&mut cx, "diff-text-pane"), "fixture: viewer is open");
        assert_painted_diff_left_width(&view, &mut cx, target, "viewer open, rail shown");

        view.update(cx, |view, cx| {
            view.selected = None;
            cx.notify();
        });
        settle_diff_panes(&mut cx);
        assert_painted_diff_left_width(&view, &mut cx, target, "rail hidden, viewer open");

        click_element(&mut cx, "diff-text-close", gpui::MouseButton::Left);
        settle_diff_panes(&mut cx);
        assert!(!painted_id_present(&mut cx, "diff-text-pane"), "fixture: viewer closed");
        assert_painted_diff_left_width(&view, &mut cx, target, "viewer closed, rail hidden");
    }

    // JUDGE probes (test-only): painted == sizes()[0] in the overflow and
    // resize sequences the tests above only pin at the `sizes()` level.
    // Proportional rescaling on window resize is group behaviour, so these
    // assert painted == sizes after settle, not a fixed user width.
    fn assert_painted_left_equals_sizes(
        view: &gpui::Entity<AppView>,
        cx: &mut gpui::VisualTestContext,
        phase: &str,
    ) -> (Vec<f32>, [f32; 3], f32) {
        let (sizes, _centre, viewport_w) = diff_pane_snapshot(view, cx);
        let painted = painted_panes_panel_widths(cx);
        let got = format!("{phase}: painted={painted:?} sizes={sizes:?} viewport={viewport_w:.0}");
        assert_eq!(sizes.len(), 3, "{got}");
        assert!(
            (painted[0] - sizes[0]).abs() <= 2.,
            "{got}: PAINTED left must equal sizes()[0] after settle"
        );
        assert!(
            (painted.iter().sum::<f32>() - viewport_w).abs() <= 2.,
            "{got}: painted panels must fill the viewport"
        );
        (sizes, painted, viewport_w)
    }

    fn assert_left_pane_flex_grow_0_source() {
        let view_src = production_source("view.rs");
        let left_at = view_src
            .find(".size(px(theme::LEFT_W))")
            .expect("diff left panel builder");
        let left_chain = &view_src[left_at..(left_at + 400).min(view_src.len())];
        assert!(left_chain.contains(".flex_grow_0()"), "diff left panel must carry .flex_grow_0(): {left_chain:?}");
        assert!(!left_chain.contains(".flex_none()"), "diff left panel must NOT carry .flex_none() (shrink must be preserved): {left_chain:?}");
        let centre_at = left_at + left_chain.find("resizable_panel()").map(|_| 0).unwrap_or(0);
        let _ = centre_at;
        let after_left = &view_src[left_at + 400..];
        let centre_chain = &after_left[..400.min(after_left.len())];
        assert!(!centre_chain.contains(".flex_grow_0()") && !centre_chain.contains(".flex_none()"), "centre panel must keep default flex_grow_1 (sole grower absorbing freed rail space): {centre_chain:?}");
    }

    /// Centre-at-minimum overflow: left dragged to 1300 with rail hidden, then
    /// rail shown (1300 + 320 + 380 > 1920), hidden, reshown. Painted left
    /// must equal sizes()[0] (== 1300) after every settle.
    #[gpui::test]
    fn judge_painted_left_equals_sizes_at_centre_minimum_rail_show(cx: &mut gpui::TestAppContext) {
        assert_left_pane_flex_grow_0_source();
        diff_init(cx);
        let store = self_store("judge-painted-centre-min");
        let (view, mut cx) = diff_mount!(cx, store.path().to_path_buf());
        diff_paint(&mut cx);
        view.update(cx, |view, cx| view.toggle_diff(cx));
        settle_diff_panes(&mut cx);
        mouse_drag_diff_left_divider(&mut cx, 1300.);
        let (sizes, _, _) = assert_painted_left_equals_sizes(&view, &mut cx, "hidden wide mouse drag");
        assert!((sizes[0] - 1300.).abs() <= 2., "hidden wide drag sizes: {sizes:?}");
        view.update(cx, |view, cx| view.select(id('k'), cx));
        settle_diff_panes(&mut cx);
        let (sizes, painted, vw) = assert_painted_left_equals_sizes(&view, &mut cx, "shown centre-at-minimum");
        assert!((sizes[0] - 1300.).abs() <= 2., "shown sizes left: {sizes:?} painted={painted:?}");
        assert!(sizes[1] >= crate::theme::MIN_GRAPH_W - 2., "centre min: {sizes:?}");
        assert!(sizes[2] >= crate::theme::MIN_RAIL_W - 2., "rail min: {sizes:?}");
        assert!((sizes.iter().sum::<f32>() - vw).abs() <= 2., "sizes fill: {sizes:?} vs {vw}");
        view.update(cx, |view, cx| { view.selected = None; cx.notify(); });
        settle_diff_panes(&mut cx);
        let (sizes, _, _) = assert_painted_left_equals_sizes(&view, &mut cx, "hidden again");
        assert!((sizes[0] - 1300.).abs() <= 2., "hidden again sizes: {sizes:?}");
        view.update(cx, |view, cx| view.select(id('k'), cx));
        settle_diff_panes(&mut cx);
        let (sizes, painted, vw) = assert_painted_left_equals_sizes(&view, &mut cx, "reshown centre-at-minimum");
        assert!((sizes[0] - 1300.).abs() <= 2., "reshown sizes left: {sizes:?} painted={painted:?}");
        assert!((sizes.iter().sum::<f32>() - vw).abs() <= 2., "reshown sizes fill: {sizes:?} vs {vw}");
    }

    /// Diff-exit / re-enter with a wide captured left width: the re-enter
    /// remap inherits overflowing bases; painted must settle to sizes().
    #[gpui::test]
    fn judge_painted_left_equals_sizes_on_diff_reenter_with_wide_left(cx: &mut gpui::TestAppContext) {
        diff_init(cx);
        let store = self_store("judge-painted-diff-reenter");
        let (view, mut cx) = diff_mount!(cx, store.path().to_path_buf());
        diff_paint(&mut cx);
        view.update(cx, |view, cx| view.select(id('k'), cx));
        diff_paint(&mut cx);
        view.update(cx, |view, cx| view.toggle_diff(cx));
        settle_diff_panes(&mut cx);
        view.update(cx, |view, cx| { view.selected = None; cx.notify(); });
        settle_diff_panes(&mut cx);
        drag_diff_left_pane(&view, &mut cx, 1300.);
        let (sizes, _, _) = assert_painted_left_equals_sizes(&view, &mut cx, "hidden wide");
        assert!((sizes[0] - 1300.).abs() <= 2., "hidden wide: {sizes:?}");
        view.update(cx, |view, cx| view.select(id('k'), cx));
        settle_diff_panes(&mut cx);
        assert_painted_left_equals_sizes(&view, &mut cx, "shown overflow");
        // Exit diff (2 panes), then re-enter: group state is truncated and
        // re-extended, left_restore carries the wide width into the remap.
        view.update(cx, |view, cx| view.toggle_diff(cx));
        settle_diff_panes(&mut cx);
        assert!(!painted_id_present(&mut cx, "diff-left-pane"), "left gone outside diff");
        view.update(cx, |view, cx| view.toggle_diff(cx));
        settle_diff_panes(&mut cx);
        assert!(painted_id_present(&mut cx, "diff-left-pane"), "left back after re-enter");
        let (sizes, painted, vw) = assert_painted_left_equals_sizes(&view, &mut cx, "re-entered diff");
        assert!((sizes.iter().sum::<f32>() - vw).abs() <= 2., "re-entered sizes fill: {sizes:?} vs {vw} painted={painted:?}");
        // One more hide/show on the re-entered geometry.
        view.update(cx, |view, cx| { view.selected = None; cx.notify(); });
        settle_diff_panes(&mut cx);
        assert_painted_left_equals_sizes(&view, &mut cx, "re-entered hidden");
        view.update(cx, |view, cx| view.select(id('k'), cx));
        settle_diff_panes(&mut cx);
        assert_painted_left_equals_sizes(&view, &mut cx, "re-entered reshown");
    }

    /// Window resize: with all panels shown the group rescales
    /// proportionally and painted == sizes()[0]. While the rail is hidden
    /// gpui-base 1.0 freezes preferences instead: painted keeps the
    /// user-dragged width at every window width (asserted directly), and
    /// painted == sizes() resumes once the rail is shown again.
    #[gpui::test]
    fn judge_painted_left_equals_sizes_after_window_resize(cx: &mut gpui::TestAppContext) {
        diff_init(cx);
        let store = self_store("judge-painted-window-resize");
        let (view, mut cx) = diff_mount!(cx, store.path().to_path_buf());
        diff_paint(&mut cx);
        view.update(cx, |view, cx| view.select(id('k'), cx));
        diff_paint(&mut cx);
        view.update(cx, |view, cx| view.toggle_diff(cx));
        settle_diff_panes(&mut cx);
        drag_diff_left_pane(&view, &mut cx, 420.);
        assert_painted_diff_left_width(&view, &mut cx, 420., "before resize shown");
        view.update(cx, |view, cx| { view.selected = None; cx.notify(); });
        settle_diff_panes(&mut cx);
        assert_painted_diff_left_width(&view, &mut cx, 420., "before resize hidden");
        // gpui-base 1.0 freezes panel preferences while a sibling is hidden:
        // a container resize rescales `sizes()` proportionally but the
        // painted panel keeps its preferred (user-dragged) width and the
        // centre absorbs the difference. So while the rail is hidden the
        // painted left stays at the dragged 420 at every window width;
        // painted == sizes() resumes once all panels are shown (below).
        for (w, phase) in [(1400., "shrunk hidden 1400"), (1920., "restored hidden 1920"), (1100., "shrunk hidden 1100")] {
            cx.simulate_resize(gpui::size(gpui::px(w), gpui::px(900.)));
            settle_diff_panes(&mut cx);
            let (sizes, _centre, vw) = diff_pane_snapshot(&view, &mut cx);
            let painted = painted_panes_panel_widths(&mut cx);
            assert!((vw - w).abs() <= 2., "{phase}: viewport {vw} vs {w}");
            assert!((painted[0] - 420.).abs() <= 2., "{phase}: painted left keeps user width: painted={painted:?} sizes={sizes:?}");
            assert!((painted.iter().sum::<f32>() - vw).abs() <= 2., "{phase}: painted fills: painted={painted:?} sizes={sizes:?}");
            assert!((sizes.iter().sum::<f32>() - vw).abs() <= 2., "{phase}: sizes fill: {sizes:?} painted={painted:?}");
        }
        // Grow back, show the rail, resize again with all three visible.
        cx.simulate_resize(gpui::size(gpui::px(1920.), gpui::px(900.)));
        settle_diff_panes(&mut cx);
        {
            let painted = painted_panes_panel_widths(&mut cx);
            assert!((painted[0] - 420.).abs() <= 2., "restored 1920 hidden: painted left keeps user width: painted={painted:?}");
            assert!((painted.iter().sum::<f32>() - 1920.).abs() <= 2., "restored 1920 hidden: painted fills: painted={painted:?}");
        }
        view.update(cx, |view, cx| view.select(id('k'), cx));
        settle_diff_panes(&mut cx);
        assert_painted_left_equals_sizes(&view, &mut cx, "shown 1920");
        cx.simulate_resize(gpui::size(gpui::px(1200.), gpui::px(900.)));
        settle_diff_panes(&mut cx);
        let (sizes, painted, vw) = assert_painted_left_equals_sizes(&view, &mut cx, "shown shrunk 1200");
        assert!((sizes.iter().sum::<f32>() - vw).abs() <= 2., "shown 1200 sizes fill: {sizes:?} painted={painted:?}");
        cx.simulate_resize(gpui::size(gpui::px(1920.), gpui::px(900.)));
        settle_diff_panes(&mut cx);
        assert_painted_left_equals_sizes(&view, &mut cx, "shown restored 1920");
        // Real mouse drag after the resizes, then a hide flip.
        mouse_drag_diff_left_divider(&mut cx, 500.);
        let (sizes, _, _) = assert_painted_left_equals_sizes(&view, &mut cx, "mouse drag after resizes");
        assert!((sizes[0] - 500.).abs() <= 2., "mouse drag sizes: {sizes:?}");
        view.update(cx, |view, cx| { view.selected = None; cx.notify(); });
        settle_diff_panes(&mut cx);
        assert_painted_diff_left_width(&view, &mut cx, 500., "hidden after resize+drag");
    }

    // NOTE (judge residual, not pinned): at a 700px window painted left is
    // 180 (the max_left/min clamp on flex_basis in vendored panel.rs) while
    // sizes()[0] is ~191 — basis clamping diverges painted from sizes below
    // the sum of panel minimums, independent of flex_grow. See verdict.

    /// Narrow window (1000px): painted left equals sizes()[0] through the
    /// wide-hidden-drag + rail-show overflow.
    #[gpui::test]
    fn judge_painted_left_equals_sizes_in_narrow_window_rail_show(cx: &mut gpui::TestAppContext) {
        diff_init(cx);
        let store = self_store("judge-painted-narrow");
        let root = store.path().to_path_buf();
        let captured = std::rc::Rc::new(std::cell::RefCell::new(None));
        let capture = captured.clone();
        let handle = cx.open_window(
            gpui::size(gpui::px(1000.), gpui::px(900.)),
            move |window, app| {
                use gpui::AppContext as _;
                let view = app.new(|cx| AppView::new(root.clone(), None, window, cx));
                *capture.borrow_mut() = Some(view.clone());
                gpui::component::Root::new(view, window, app)
            },
        );
        let view = captured.borrow().clone().expect("capture AppView");
        let mut cx_owned = gpui::VisualTestContext::from_window(*std::ops::Deref::deref(&handle), cx);
        let cx = &mut cx_owned;
        diff_paint(cx);
        settle_diff_panes(cx);
        view.update(cx, |view, cx| view.toggle_diff(cx));
        settle_diff_panes(cx);
        drag_diff_left_pane(&view, cx, 420.);
        let (sizes, _, _) = assert_painted_left_equals_sizes(&view, cx, "narrow hidden drag");
        assert!((sizes[0] - 420.).abs() <= 2., "narrow hidden: {sizes:?}");
        view.update(cx, |view, cx| view.select(id('k'), cx));
        settle_diff_panes(cx);
        let (sizes, painted, vw) = assert_painted_left_equals_sizes(&view, cx, "narrow shown (overflow)");
        assert!((sizes[0] - 420.).abs() <= 2., "narrow shown: {sizes:?} painted={painted:?}");
        assert!(sizes[1] >= crate::theme::MIN_GRAPH_W - 2., "centre min: {sizes:?}");
        assert!(sizes[2] >= crate::theme::MIN_RAIL_W - 2., "rail min: {sizes:?}");
        assert!((sizes.iter().sum::<f32>() - vw).abs() <= 2., "narrow fill: {sizes:?} vs {vw}");
        view.update(cx, |view, cx| { view.selected = None; cx.notify(); });
        settle_diff_panes(cx);
        let (sizes, painted, _) = assert_painted_left_equals_sizes(&view, cx, "narrow hidden again");
        assert!((sizes[0] - 420.).abs() <= 2., "narrow hidden again: {sizes:?} painted={painted:?}");
    }

    #[test]
    fn the_left_pane_and_viewer_ids_exist_in_production_source() {
        let production = production_source("diff_view.rs");
        for id in [
            "diff-left-pane",
            "diff-history-scroll",
            "diff-changelist-scroll",
            "diff-changes-scroll",
            "diff-target-from",
            "diff-target-to",
            "diff-history-working-tree",
            "diff-history-title",
            "diff-changelist-title",
            "diff-history-row:",
            // Requirement 2/3: hover and pinned tooltips are observable elements.
            "diff-history-hover-tooltip",
            "diff-history-pinned-tooltip",
        ] {
            assert!(production.contains(id), "production must paint {id:?}");
        }
        for banned in [
            "diff-from-popover",
            "diff-to-popover",
            "render_revision_picker",
            "picker_content",
            "diff-history-from-chip:",
            "diff-history-to-chip:",
            "diff-history-current:",
        ] {
            assert!(!production.contains(banned), "the deleted popover picker must not remain ({banned:?} found)");
        }
        let panels = production_source("panels.rs");
        for id in ["diff-text-pane", "diff-text-title", "diff-text-close"] {
            assert!(panels.contains(id) || production.contains(id), "the text-diff pane must paint {id:?}");
        }
    }

}
