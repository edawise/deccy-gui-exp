//! Diff mode: the state one comparison's compute writes into, the one-line summary the tab
//! renders from `deccy`'s own graph diff, and the tab itself.
//!
//! The state machine is deliberately small: [`DiffState::new`] starts a comparison that is
//! already running, [`DiffState::accept`] applies a finished compute only for the newest
//! generation and [`render_diff_tab`] paints whatever the state currently holds. Nothing here
//! recomputes a fact `deccy::diff::diff` already reported; the summary reads its four counts.
//!
//! The tab's body reads one answered comparison and nothing else: an impact row per category
//! that moved, the three node sections in `added`, `removed`, `changed` order, and the facts of
//! the node the rail has selected. Every string the tab paints itself goes through a component
//! [`Label`], since a bare `div().child("text")` paints nothing the headless probes can observe.

use gpui::base::TestSupportExt as _;
use gpui::component::button::{Button, ButtonVariants as _};
use gpui::component::input::{Input as TextInput, InputState};
use gpui::component::label::Label;
use gpui::component::popover::Popover;
use gpui::component::scroll::ScrollableElement as _;
use gpui::component::{Disableable as _, Sizable as _};
use gpui::prelude::*;
use gpui::{div, px, Anchor, Entity, KeyDownEvent, Rgba};

use crate::diff_engine;
use crate::theme;
use crate::view::{AppView, CloseEditor};

/// Which side of a comparison a revision picker edits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PickerSide {
    From,
    To,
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

/// One comparison's bookkeeping: what was asked, what came back and which generation owns it.
pub(crate) struct DiffState {
    pub request: diff_engine::DiffRequest,
    pub result: Option<std::rc::Rc<diff_engine::DiffResult>>,
    pub error: Option<String>,
    pub running: bool,
    pub generation: u64,
    pub overlay: bool,
    /// The side whose revision picker is open, if any.
    pub picker: Option<PickerSide>,
    /// The revisions the background lister has answered with, once it has.
    pub revisions: Option<Result<Vec<deccy::vcs::Change>, String>>,
    /// True for a fresh session until the default side has been resolved.
    pub resolve_default: bool,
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
            picker: None,
            revisions: None,
            resolve_default: true,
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

/// `+2 added · −1 removed · ~3 changed · 9 unchanged` from deccy's own GraphDiff counts.
pub(crate) fn counts_line(graph: &deccy::diff::GraphDiff) -> String {
    format!(
        "+{} added · −{} removed · ~{} changed · {} unchanged",
        graph.added.len(),
        graph.removed.len(),
        graph.changed.len(),
        graph.unchanged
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

/// `from <side>` / `to <side>` for the two sides the live request names.
fn side_labels(diff: Option<&DiffState>) -> (String, String) {
    let Some(diff) = diff else {
        return ("from".to_string(), "to".to_string());
    };
    (
        format!("from {}", diff.request.from.label()),
        format!("to {}", diff.request.to.label()),
    )
}

/// The first `len` characters of `text`; never splits a character.
fn short(text: &str, len: usize) -> &str {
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
/// (kind, type, title, rationale), then prose, then claims, then pins; omitted parts leave no stray separators.
#[allow(dead_code)] // the Diff tab body lands later, tests cover it now
pub(crate) fn summarize(change: &deccy::diff::NodeChange) -> String {
    let mut parts: Vec<String> = Vec::new();
    for name in ["kind", "type", "title", "rationale"] {
        if change.fields.iter().any(|field| field.name() == name) {
            parts.push(name.to_string());
        }
    }
    if change.prose.is_some() {
        parts.push("prose".to_string());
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

/// One detail row per changed fact, in this order: digest, then each field change, prose, claims, pins.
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
            "prose {} \u{2192} {} bytes",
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

/// One section of the tab body: a muted header line over the rows that follow it.
fn section(id: &'static str, title: String) -> gpui::Div {
    div().flex().flex_col().gap_1().child(
        Label::new(title)
            .id(id)
            .text_size(px(theme::TEXT_SMALL))
            .text_color(*theme::MUTED),
    )
}

/// What one node row paints: the id it is keyed by, its mark, its `kind · type`, its title and
/// the summary a changed node carries. Gathered here so [`node_row`] stays a two-argument
/// builder instead of a long parameter list.
struct NodeRowText<'a> {
    id: &'a str,
    marker: &'static str,
    kind: &'a str,
    kind_type: &'a str,
    title: &'a str,
    summary: Option<String>,
}

/// One node row: its mark, its abbreviated id, `kind · type`, its title, a changed node's
/// summary, and the muted note when the id is gone from the working tree.
fn node_row(
    view: &mut AppView,
    cx: &mut gpui::Context<AppView>,
    text: NodeRowText<'_>,
) -> gpui::AnyElement {
    let NodeRowText {
        id,
        marker,
        kind,
        kind_type,
        title,
        summary,
    } = text;
    let model = view.model.as_ref();
    let working = view.working_model();
    let known = model.is_some_and(|model| model.nodes.contains_key(id));
    // The muted note answers a different question from the click rule: an overlay card is in
    // the displayed model and still gone from the working tree.
    let gone = !working.is_some_and(|model| model.nodes.contains_key(id));
    let mut row = div()
        .id(format!("diff-node:{id}"))
        .test_support()
        .flex()
        .items_center()
        .gap_1()
        .child(
            Label::new(marker)
                .id(format!("diff-node-mark:{id}"))
                .text_size(px(theme::TEXT_SMALL))
                .text_color(*theme::MUTED),
        )
        .child(
            Label::new(short(id, 8))
                .id(format!("diff-node-id:{id}"))
                .text_size(px(theme::TEXT_SMALL))
                .text_color(*theme::TEXT),
        )
        .child(
            Label::new(format!("{kind} \u{b7} {kind_type}"))
                .id(format!("diff-node-kind:{id}"))
                .text_size(px(theme::TEXT_SMALL))
                .text_color(*theme::MUTED),
        )
        .child(
            Label::new(title.to_string())
                .id(format!("diff-node-title:{id}"))
                .text_size(px(theme::TEXT_SMALL))
                .text_color(*theme::TEXT),
        );
    if let Some(summary) = summary {
        row = row.child(
            Label::new(summary)
                .id(format!("diff-node-summary:{id}"))
                .text_size(px(theme::TEXT_SMALL))
                .text_color(*theme::WARN),
        );
    }
    if known {
        let id = id.to_string();
        row = row.on_click(cx.listener(move |view, _, _, cx| view.select(id.clone(), cx)));
    }
    if gone {
        row = row.child(
            Label::new("not in the working tree")
                .id(format!("diff-node-gone:{id}"))
                .text_size(px(theme::TEXT_SMALL))
                .text_color(*theme::MUTED),
        );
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

/// The tab's body below the status line: impact, the three node sections and, for the selected
/// node, the facts that changed. Empty while no comparison has been answered.
fn diff_body(view: &mut AppView, cx: &mut gpui::Context<AppView>) -> Vec<gpui::AnyElement> {
    let Some(result) = view.diff.as_ref().and_then(|diff| diff.result.clone()) else {
        return Vec::new();
    };
    let selected = view.selected.clone();
    let mut sections: Vec<gpui::AnyElement> = Vec::new();

    let impact = impact_rows(&result.graph.impact);
    if !impact.is_empty() {
        let mut block = section("diff-impact-title", "Impact".to_string());
        for row in impact {
            let text = format!("{} +{} \u{2212}{}", row.label, row.introduced, row.resolved);
            let node = row.node.clone();
            let known = node.as_ref().is_some_and(|id| {
                view.model
                    .as_ref()
                    .is_some_and(|m| m.nodes.contains_key(id))
            });
            let mut item = div()
                .id(format!("diff-impact:{}", row.label))
                .test_support()
                .flex()
                .items_center()
                .gap_1()
                .child(
                    Label::new(text)
                        .id(format!("diff-impact-text:{}", row.label))
                        .text_size(px(theme::TEXT_SMALL))
                        .text_color(*theme::TEXT),
                );
            if let (true, Some(id)) = (known, node) {
                item =
                    item.on_click(cx.listener(move |view, _, _, cx| view.select(id.clone(), cx)));
            }
            block = block.child(item);
        }
        sections.push(block.into_any_element());
    }

    let added = &result.graph.added;
    if !added.is_empty() {
        let mut block = section("diff-added-title", format!("added {}", added.len()));
        for entry in added {
            block = block.child(node_row(
                view,
                cx,
                NodeRowText {
                    id: &entry.id,
                    marker: "+",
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
        let mut block = section("diff-removed-title", format!("removed {}", removed.len()));
        for entry in removed {
            block = block.child(node_row(
                view,
                cx,
                NodeRowText {
                    id: &entry.id,
                    marker: "\u{2212}",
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
        let mut block = section("diff-changed-title", format!("changed {}", changed.len()));
        for change in changed {
            let (kind, kind_type, title) = changed_meta(&result, &change.id);
            block = block.child(node_row(
                view,
                cx,
                NodeRowText {
                    id: &change.id,
                    marker: "~",
                    kind: &kind,
                    kind_type: &kind_type,
                    title: &title,
                    summary: Some(summarize(change)),
                },
            ));
        }
        sections.push(block.into_any_element());
    }

    if let Some(mark) = selected.as_deref().and_then(|id| result.marks.get(id)) {
        let id = selected.clone().unwrap_or_default();
        let mut block = section(
            "diff-changes-title",
            format!("Changes \u{b7} {}", short(&id, 8)),
        );
        match mark {
            diff_engine::Mark::Changed => {
                if let Some(change) = result.graph.changed.iter().find(|entry| entry.id == id) {
                    for (index, line) in fact_lines(change).into_iter().enumerate() {
                        block = block.child(
                            Label::new(line)
                                .id(format!("diff-fact:{index}"))
                                .text_size(px(theme::TEXT_SMALL))
                                .text_color(*theme::TEXT),
                        );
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
                        .text_color(*theme::TEXT),
                    );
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
                        .text_color(*theme::TEXT),
                    );
                }
            }
        }
        sections.push(block.into_any_element());
    }

    sections
}

/// One picker's content: the working-tree row, the free-text revision field and the listed
/// revisions. The `to` side takes no revision yet, so its field and rows stay disabled.
fn picker_content(
    view_entity: Entity<AppView>,
    side: PickerSide,
    input: Entity<InputState>,
    revisions: Option<Result<Vec<deccy::vcs::Change>, String>>,
) -> gpui::Div {
    let to_side = side == PickerSide::To;
    let suffix = match side {
        PickerSide::From => "from",
        PickerSide::To => "to",
    };

    let working_view = view_entity.clone();
    let mut menu = div().w(px(260.)).flex().flex_col().gap_1().child(
        Button::new(format!("diff-working-tree:{suffix}"))
            .label("working tree")
            .tooltip("Compare against the working tree")
            .ghost()
            .outline()
            .small()
            .on_click(move |_, _, cx| {
                working_view.update(cx, |view, cx| {
                    view.set_diff_side(side, diff_engine::DiffSide::WorkingTree, cx);
                });
            }),
    );

    let field_view = view_entity.clone();
    let escape_view = view_entity.clone();
    let field = div()
        .id(format!("diff-revision-field:{suffix}"))
        .when(to_side, |this| {
            this.aria_description("comparing against a revision is not available yet")
        })
        .on_action(move |_: &CloseEditor, _, cx| {
            // The field's `Input` key context binds Escape to `CloseEditor`, so with the field
            // focused Escape resolves to that action at the input's dispatch node instead of
            // the popover's own `Cancel`. The action then bubbles up the deferred popover tree
            // only, which never reaches the app root's `CloseEditor` handler: catch it here and
            // close the picker, leaving selection, filters, search and the typed text alone.
            escape_view.update(cx, |view, cx| view.close_diff_picker(cx));
        })
        .on_key_down(move |event: &KeyDownEvent, _, cx| {
            if event.keystroke.key.as_str() != "enter" {
                return;
            }
            cx.stop_propagation();
            field_view.update(cx, |view, cx| {
                let text = view.diff_revision_input.read(cx).value().to_string();
                view.set_diff_side(side, diff_engine::DiffSide::Revision(text), cx);
            });
        })
        .child(
            TextInput::new(&input)
                .appearance(false)
                .with_size(px(28.))
                .w_full()
                .text_size(px(theme::TEXT_SMALL))
                .disabled(to_side),
        );
    menu = menu.child(field);

    match revisions {
        None => {
            menu = menu.child(
                Label::new("listing revisions\u{2026}")
                    .id("diff-revisions-pending")
                    .text_size(px(theme::TEXT_SMALL))
                    .text_color(*theme::MUTED),
            );
        }
        Some(Err(error)) => {
            menu = menu.child(
                Label::new(error)
                    .id("diff-revisions-error")
                    .text_size(px(theme::TEXT_SMALL))
                    .text_color(*theme::DANGER),
            );
        }
        Some(Ok(changes)) => {
            for change in changes {
                let revision = change.revision.clone();
                let description = if change.description.is_empty() {
                    "(no description)".to_string()
                } else {
                    change.description.clone()
                };
                let text = format!("{} \u{b7} {description}", short(&revision, 8));
                let row_id = format!("diff-revision:{revision}");
                let row_view = view_entity.clone();
                let row = if to_side {
                    Button::new(row_id)
                        .label(text)
                        .tooltip("comparing against a revision is not available yet")
                        .disabled(true)
                        .ghost()
                        .small()
                } else {
                    Button::new(row_id)
                        .label(text)
                        .tooltip("Compare from this revision")
                        .ghost()
                        .small()
                        .on_click(move |_, _, cx| {
                            row_view.update(cx, |view, cx| {
                                view.set_diff_side(
                                    side,
                                    diff_engine::DiffSide::Revision(revision.clone()),
                                    cx,
                                );
                            });
                        })
                };
                menu = menu.child(row);
            }
        }
    }
    menu
}

/// The controlled popover for one side, trigger button included (same shape as `render_filters_menu`).
#[allow(dead_code)] // the Diff tab header lands later, tests cover it now
pub(crate) fn render_revision_picker(
    view: &mut AppView,
    side: PickerSide,
    cx: &mut gpui::Context<AppView>,
) -> gpui::AnyElement {
    let (from_label, to_label) = side_labels(view.diff.as_ref());
    let open = view
        .diff
        .as_ref()
        .is_some_and(|diff| diff.picker == Some(side));
    let revisions = view.diff.as_ref().and_then(|diff| diff.revisions.clone());
    let input = view.diff_revision_input.clone();
    let view_entity = cx.entity();

    let trigger = match side {
        PickerSide::From => Button::new("diff-from")
            .label(from_label)
            .tooltip("Choose the revision the comparison starts from")
            .ghost()
            .outline()
            .small()
            .dropdown_caret(true),
        PickerSide::To => Button::new("diff-to")
            .label(to_label)
            .tooltip("Choose the revision the comparison ends at")
            .ghost()
            .outline()
            .small()
            .dropdown_caret(true),
    };

    let popover = match side {
        PickerSide::From => Popover::new("diff-from-popover"),
        PickerSide::To => Popover::new("diff-to-popover"),
    };

    let open_view = view_entity.clone();
    let content_view = view_entity.clone();
    popover
        .anchor(Anchor::TopLeft)
        .offset(px(4.))
        .open(open)
        .trigger(trigger)
        .on_open_change(move |is_open, _, cx| {
            let is_open = *is_open;
            open_view.update(cx, move |view, cx| {
                if is_open {
                    view.open_diff_picker(side, cx);
                } else {
                    view.close_diff_picker(cx);
                }
            });
        })
        .content(move |_, _, _| {
            picker_content(content_view.clone(), side, input.clone(), revisions.clone())
        })
        .into_any_element()
}

pub(crate) fn render_diff_tab(
    view: &mut AppView,
    cx: &mut gpui::Context<AppView>,
) -> gpui::AnyElement {
    let overlay = view.diff.as_ref().is_some_and(|diff| diff.overlay);
    let background = if overlay {
        *theme::RAISED
    } else {
        *theme::PANEL
    };
    let (status, status_color) = status_line(view.diff.as_ref());

    let header = div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap_2()
        .child(render_revision_picker(view, PickerSide::From, cx))
        .child(render_revision_picker(view, PickerSide::To, cx))
        .child(
            Button::new("diff-swap")
                .label("swap")
                .tooltip("Swap needs a revision on the to side")
                .disabled(true)
                .ghost()
                .outline()
                .small(),
        )
        .child(
            Button::new("diff-refresh")
                .label("refresh")
                .tooltip("Recompute the comparison")
                .ghost()
                .outline()
                .small()
                .on_click(cx.listener(|view, _, _, cx| {
                    // The tab's own refresh is a user-initiated compute: it refits when it lands.
                    view.diff_refit = true;
                    view.refresh_diff(cx)
                })),
        )
        .child(
            Button::new("diff-close")
                .label("close")
                .tooltip("Leave diff mode")
                .ghost()
                .outline()
                .small()
                .on_click(cx.listener(|view, _, _, cx| view.close_diff(cx))),
        );

    // The widget renames the source id to (id, "content") and keys its scroll state on its
    // own id, so the public id has to be re-applied after the wrapper exists.
    let body = div()
        .id("diff-scroll")
        .flex_1()
        .min_h(px(0.))
        .overflow_y_scrollbar()
        .id("diff-scroll")
        .flex()
        .flex_col()
        .gap_2()
        .child(
            Label::new(status)
                .id("diff-status")
                .text_size(px(theme::TEXT_SMALL))
                .text_color(status_color),
        )
        .children(diff_body(view, cx));

    div()
        .flex_1()
        .min_h(px(0.))
        .flex()
        .flex_col()
        .gap_2()
        .pt_2()
        .bg(background)
        .child(header)
        .child(body)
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
        counts_line, fact_lines, impact_rows, summarize, DiffState, ImpactRow, PickerSide,
    };
    use crate::diff_engine::{self, from_snapshots, DiffError, DiffRequest, DiffResult, DiffSide};
    use crate::panels::DetailTab;
    use crate::view::AppView;

    static NEXT_STORE: AtomicUsize = AtomicUsize::new(0);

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
            "+2 added · −1 removed · ~3 changed · 9 unchanged"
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
            picker: None,
            revisions: None,
            resolve_default: false,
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

    /// Focus the revision picker's free-text field and press Enter inside it.
    fn press_enter_in_revision_input(
        view: &gpui::Entity<AppView>,
        cx: &mut gpui::VisualTestContext,
    ) {
        use gpui::test::TestWindowExt as _;
        use gpui::Focusable as _;
        cx.update(|window, cx| {
            let handle = view.read_with(cx, |view: &AppView, cx| {
                view.diff_revision_input.read(cx).focus_handle(cx)
            });
            window.focus(&handle, cx);
            window.press("enter", cx);
        });
    }

    /// Type `text` into the revision picker's free-text field without touching any other state.
    fn fill_revision_input(
        view: &gpui::Entity<AppView>,
        text: &str,
        cx: &mut gpui::VisualTestContext,
    ) {
        cx.update(|window, cx| {
            let input = view.read_with(cx, |view: &AppView, _| view.diff_revision_input.clone());
            input.update(cx, |state, cx| state.set_value(text, window, cx));
        });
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
        assert_eq!(on.1, DetailTab::Diff, "d must select the Diff tab");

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
            DetailTab::Diff,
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
    fn diff_mode_paints_a_third_rail_tab(cx: &mut gpui::TestAppContext) {
        diff_init(cx);
        let store = self_store("rail-tab");
        let (view, mut cx) = diff_mount!(cx, store.path().to_path_buf());

        view.update(cx, |view, cx| {
            view.diff = Some(DiffState {
                request: self_request(),
                result: None,
                error: None,
                running: true,
                generation: 0,
                overlay: true,
                picker: None,
                revisions: None,
                resolve_default: false,
            });
            cx.notify();
        });
        diff_paint(&mut cx);

        let paths = diff_paths(&mut cx);
        assert!(
            paths.iter().any(|path| path.contains("Name(\"tab-diff\")")),
            "diff mode must paint the rail's third tab; the marker div must carry its id and be \
             registered with `.test_support()` (a no-op outside test builds) so the painted tree \
             can see it: {paths:?}"
        );
    }

    #[gpui::test]
    fn the_diff_tab_paints_its_scroll_owner_with_counts_and_refusals(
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
                picker: None,
                revisions: None,
                resolve_default: false,
            });
            view.detail_tab = DetailTab::Diff;
            cx.notify();
        });
        diff_paint(&mut cx);

        let paths = diff_paths(&mut cx);
        assert!(
            paths
                .iter()
                .any(|path| path.contains("Name(\"diff-scroll\")")),
            "the Diff tab must paint its diff-scroll id: {paths:?}"
        );
        assert!(
            cx.debug_bounds("scrollbar-overlay").is_some(),
            "the Diff tab must own the component's themed scroll container"
        );

        let texts = diff_painted_texts(&mut cx);
        for needle in [
            "+2 added · −1 removed · ~3 changed · 9 unchanged",
            "from working tree",
            "to working tree",
        ] {
            assert!(
                texts.iter().any(|text| text.contains(needle)),
                "the Diff tab must paint {needle:?}: {texts:?}"
            );
        }

        // A refusal replaces the summary with deccy's own text.
        let stray = Store::new("tab-body-stray");
        stray.write(&decision(&id('k'), "Only node"));
        fs::write(
            stray.path().join(".deccy/nodes/stray.txt"),
            b"not a node record\n",
        )
        .expect("write the stray file");
        let refusal = match diff_engine::compute(stray.path(), &path_var(), &self_request()) {
            Ok(_) => panic!("a stray file in .deccy/nodes must not compute"),
            Err(error) => error.to_string(),
        };
        assert!(
            refusal.contains("stray.txt"),
            "the refusal fixture must name the stray file: {refusal:?}"
        );

        view.update(cx, |view, cx| {
            if let Some(diff) = view.diff.as_mut() {
                diff.result = None;
                diff.error = Some(refusal.clone());
            }
            cx.notify();
        });
        diff_paint(&mut cx);

        let texts = diff_painted_texts(&mut cx);
        assert!(
            texts.iter().any(|text| text.contains("stray.txt")),
            "an error must paint the refusal's own text: {texts:?}"
        );
        assert!(
            !texts
                .iter()
                .any(|text| text.contains("+2 added · −1 removed")),
            "an error must replace the counts line: {texts:?}"
        );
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
                picker: None,
                revisions: None,
                resolve_default: false,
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
                picker: None,
                revisions: None,
                resolve_default: false,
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

        cx.update(|window, cx| window.click("diff-toggle", cx));
        let on = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                (view.diff.is_some(), view.detail_tab)
            })
        });
        assert!(on.0, "pressing diff-toggle must enter diff mode");
        assert_eq!(
            on.1,
            DetailTab::Diff,
            "pressing diff-toggle must select the Diff tab"
        );

        cx.run_until_parked();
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
            .unwrap_or_else(|| panic!("the diff tab header must render {needle}: {production:?}"));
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
    fn the_right_rail_declares_a_third_diff_tab_and_maps_three_indices() {
        let panels = production_source("panels.rs");
        let rail = function_source(&panels, "fn render_right_rail(");

        assert!(
            rail.contains("\"tab-diff\""),
            "the right rail must declare a tab-diff marker: {rail:?}"
        );
        assert!(
            rail.contains(".label(\"Diff\")"),
            "the third rail tab must be labelled Diff: {rail:?}"
        );
        assert_eq!(
            rail.matches("Tab::new()").count(),
            3,
            "the right rail must declare exactly three tabs: {rail:?}"
        );
        assert!(
            rail.contains("view.detail_tab = if *index == 0"),
            "the rail must keep its index mapping: {rail:?}"
        );
        assert!(
            rail.contains("DetailTab::Diff"),
            "the rail's mapping and body must reach DetailTab::Diff: {rail:?}"
        );
        assert!(
            rail.contains("diff_view::render_diff_tab"),
            "the Diff body must render the diff tab: {rail:?}"
        );
    }

    #[test]
    fn the_toolbar_mounts_the_diff_toggle_before_the_filters_menu() {
        let panels = production_source("panels.rs");
        let toolbar = function_source(&panels, "fn render_toolbar(");

        let toggle_at = toolbar
            .find("Button::new(\"diff-toggle\")")
            .unwrap_or_else(|| panic!("render_toolbar must render the diff toggle: {toolbar:?}"));
        let filters_at = toolbar
            .find("render_filters_menu(view, cx)")
            .unwrap_or_else(|| panic!("render_toolbar must mount the filters menu: {toolbar:?}"));
        assert!(
            toggle_at < filters_at,
            "the diff toggle must sit before the filters menu in the actions row: \
             toggle at {toggle_at}, filters at {filters_at}"
        );

        let rest = &toolbar[toggle_at..];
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
            ".selected(view.diff.is_some())",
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
        for (id, label) in [("diff-refresh", "refresh"), ("diff-close", "close")] {
            let needle = format!("Button::new(\"{id}\")");
            let at = production.find(&needle).unwrap_or_else(|| {
                panic!("the diff tab header must render {needle}: {production:?}")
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
                "{id} must keep its visible label {label:?}: {button:?}"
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

    #[test]
    fn the_diff_scroll_owner_uses_the_component_scrollbar_and_reapplies_its_id() {
        let production = production_source("diff_view.rs");
        assert!(
            production.contains(".id(\"diff-scroll\")"),
            "the diff tab must own a diff-scroll id: {production:?}"
        );
        assert_eq!(
            production.matches(".overflow_y_scrollbar(").count(),
            1,
            "the diff tab must own exactly one component scroll container: {production:?}"
        );
        assert!(
            !production.contains(".overflow_y_scroll("),
            "the diff tab must not use the bare gpui overflow: {production:?}"
        );

        let compact: String = production
            .chars()
            .filter(|ch| !ch.is_whitespace())
            .collect();
        let scroll_at = compact
            .find(".overflow_y_scrollbar(")
            .expect("the diff tab must use the component scroll container");
        let id_at = compact
            .rfind(".id(\"diff-scroll\")")
            .expect("the diff tab must keep its diff-scroll id");
        assert!(
            scroll_at < id_at,
            "the id must be re-applied after .overflow_y_scrollbar(), which renames the caller's \
             element: scroll at {scroll_at}, id at {id_at}"
        );
    }

    // -----------------------------------------------------------------------------------------
    // Judge pass: counterexamples the red suite left unpinned.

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
                picker: None,
                revisions: None,
                resolve_default: false,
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
            Some("+0 added · −0 removed · ~0 changed · 1 unchanged"),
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

        cx.update(|window, cx| window.click("diff-toggle", cx));
        cx.run_until_parked();
        let state = diff_snapshot(&view, cx);
        assert!(
            state.0,
            "the toolbar toggle must work while the editor is open"
        );
        assert_eq!(state.9, DetailTab::Diff, "the Diff tab is selected");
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
                .any(|path| path.contains("Name(\"diff-scroll\")")),
            "the Diff tab must paint while the editor is open: {paths:?}"
        );
    }

    #[gpui::test]
    fn the_diff_tab_renders_without_a_diff_state(cx: &mut gpui::TestAppContext) {
        diff_init(cx);
        let store = self_store("no-state");
        let (view, cx) = diff_mount!(cx, store.path().to_path_buf());

        view.update(cx, |view, cx| {
            view.diff = None;
            view.detail_tab = DetailTab::Diff;
            cx.notify();
        });
        diff_paint(cx);

        let texts = diff_painted_texts(cx);
        assert!(
            texts.iter().any(|text| text == "diff mode is off"),
            "a Diff tab with no state must say so instead of panicking: {texts:?}"
        );
        assert!(
            texts.iter().any(|text| text == "from") && texts.iter().any(|text| text == "to"),
            "the side labels must still render with no request: {texts:?}"
        );
        let paths = diff_paths(cx);
        assert!(
            paths
                .iter()
                .any(|path| path.contains("Name(\"diff-scroll\")")),
            "the scroll owner must still be painted: {paths:?}"
        );
        assert!(
            cx.debug_bounds("scrollbar-overlay").is_some(),
            "the component scroll container must still be owned"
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
            Some("+0 added · −0 removed · ~0 changed · 1 unchanged"),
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
        assert_eq!(odd.9, DetailTab::Diff, "the Diff tab is selected");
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
            "+0 added · −0 removed · ~0 changed · 0 unchanged",
            "an empty comparison must still render all four counts"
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
            format!(
                "+0 added · −0 removed · ~0 changed · {} unchanged",
                usize::MAX
            ),
            "a very large unchanged count must render in full"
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
            "+1 added · −0 removed · ~0 changed · 1 unchanged",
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
            "prose",
            "a node whose only difference is its prose summarizes to that one word"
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
            "kind, type, title, rationale, prose, claims +1 \u{2212}1 ~1, pins +2 \u{2212}1 ~1",
            "fields come in record order, then prose, then claims, then pins"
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
            vec![digest.clone(), "prose 12 \u{2192} 34 bytes".to_string()]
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
                "prose 12 \u{2192} 34 bytes".to_string(),
                "claim + src/a.rs 1a2b3c4d".to_string(),
                "claim \u{2212} src/a.rs 1a2b3c4d".to_string(),
                "claim ~ src/a.rs 1a2b3c4d \u{2192} 5e6f7a8b".to_string(),
                "pin + head lmlpxunw 1a2b3c4d".to_string(),
                "pin \u{2212} tail lmlpxunw 1a2b3c4d".to_string(),
                "pin ~ head lmlpxunw 1a2b3c4d \u{2192} 5e6f7a8b".to_string(),
            ],
            "the whole detail list is digest, fields, prose, claims, pins"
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
    fn diff_state_new_starts_with_no_picker_no_revisions_and_an_unresolved_default_side() {
        let state = DiffState::new(self_request());
        assert_eq!(state.picker, None, "a new state opens no picker");
        assert_eq!(
            state.revisions, None,
            "a new state has listed no revisions yet"
        );
        assert!(
            state.resolve_default,
            "a fresh session must still resolve its default side"
        );
    }

    // -----------------------------------------------------------------------------------------
    // Revision pickers and the Diff tab's content: headless behaviour.

    #[gpui::test]
    fn the_diff_tab_header_paints_both_pickers_a_disabled_swap_and_one_tooltip_each(
        cx: &mut gpui::TestAppContext,
    ) {
        diff_init(cx);
        let store = self_store("header");
        let (view, mut cx) = diff_mount!(cx, store.path().to_path_buf());
        view.update(cx, |view, cx| {
            view.diff = Some(DiffState {
                request: self_request(),
                result: None,
                error: None,
                running: true,
                generation: 0,
                overlay: true,
                picker: None,
                revisions: None,
                resolve_default: false,
            });
            view.detail_tab = DetailTab::Diff;
            cx.notify();
        });
        diff_paint(&mut cx);

        let header = [
            ("diff-from", "from working tree"),
            ("diff-to", "to working tree"),
            ("diff-swap", "swap"),
            ("diff-refresh", "refresh"),
            ("diff-close", "close"),
        ];
        for (id, label) in header {
            let element = diff_element(&mut cx, id);
            let paths = diff_paths(&mut cx);
            let element = element.unwrap_or_else(|| {
                panic!("the Diff tab header must paint Button::new({id:?}): {paths:?}")
            });
            assert_eq!(
                element.label(),
                Some(label),
                "{id} must be labelled {label:?}"
            );
            let tooltip = element
                .description()
                .unwrap_or_else(|| panic!("{id} must carry a tooltip: {paths:?}"));
            assert!(
                !tooltip.is_empty(),
                "{id} must carry a non-empty tooltip: {tooltip:?}"
            );
            if id == "diff-swap" {
                assert_eq!(
                    tooltip, "Swap needs a revision on the to side",
                    "the disabled swap explains itself"
                );
                assert_eq!(
                    element.disabled(),
                    Some(true),
                    "swap stays disabled until the to side names a revision"
                );
            }
        }

        let strings = diff_labels_and_texts(&mut cx);
        for shortcut in ["\u{2318}", "\u{2325}", "cmd-", "esc", "(r)", "(c)", "(,)"] {
            assert!(
                !strings.iter().any(|text| text.contains(shortcut)),
                "no painted label may spell the shortcut {shortcut:?}: {strings:?}"
            );
        }

        let production = production_source("diff_view.rs");
        for (id, _) in header {
            let button = diff_button_source(&production, id);
            assert_eq!(
                tooltip_calls(button).len(),
                1,
                "{id} must carry exactly one tooltip builder: {button:?}"
            );
        }
    }

    #[gpui::test]
    fn clicking_diff_from_lists_the_revisions_and_a_row_recomputes_from_one(
        cx: &mut gpui::TestAppContext,
    ) {
        use gpui::test::TestWindowExt as _;
        if !git_available() {
            println!("skip: git is not on PATH");
            return;
        }
        diff_init(cx);
        let (store, head) = git_store("picker-from");
        let (view, mut cx) = diff_mount!(cx, store.path().to_path_buf());
        diff_paint(&mut cx);
        view.update(cx, |view, cx| view.toggle_diff(cx));
        cx.run_until_parked();
        diff_paint(&mut cx);

        cx.update(|window, cx| window.click("diff-from", cx));
        let opened = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                view.diff.as_ref().map(|diff| diff.picker)
            })
        });
        assert_eq!(
            opened,
            Some(Some(PickerSide::From)),
            "clicking diff-from must open the From picker"
        );

        cx.run_until_parked();
        let listed = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                view.diff.as_ref().and_then(|diff| diff.revisions.clone())
            })
        });
        let listed = listed.expect("the picker must remember the revision list it fetched");
        let changes =
            listed.unwrap_or_else(|error| panic!("listing a git repository must succeed: {error}"));
        assert_eq!(changes.len(), 2, "both commits are listed: {changes:?}");
        assert_eq!(changes[0].revision, head, "HEAD comes first");
        assert_eq!(changes[0].description, "second subject");

        diff_paint(&mut cx);
        let texts = diff_painted_texts(&mut cx);
        let row = format!("{} \u{b7} second subject", &head[..8]);
        assert!(
            texts.iter().any(|text| text.contains(&row)),
            "the picker must paint the revision row {row:?}: {texts:?}"
        );
        assert!(
            texts.iter().any(|text| text.contains("working tree")),
            "the picker must offer a working tree row: {texts:?}"
        );

        cx.update(|window, cx| window.click(format!("diff-revision:{head}"), cx));
        let applied = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                let diff = view.diff.as_ref().expect("diff mode stays on");
                (
                    diff.request.clone(),
                    diff.picker,
                    diff.resolve_default,
                    diff.running,
                )
            })
        });
        assert_eq!(
            applied.0.from,
            DiffSide::Revision(head.clone()),
            "the clicked row must become the from side"
        );
        assert_eq!(applied.1, None, "choosing a revision closes the picker");
        assert!(
            !applied.2,
            "an explicitly chosen side is no longer a default to resolve"
        );
        assert!(applied.3, "choosing a revision must recompute");

        cx.run_until_parked();
        let settled = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                let diff = view.diff.as_ref().expect("diff mode stays on");
                (
                    diff.result.as_ref().map(|result| result.from.clone()),
                    diff.error.clone(),
                    diff.running,
                )
            })
        });
        assert_eq!(
            settled.0,
            Some(DiffSide::Revision(head)),
            "the recompute must compare against the chosen revision"
        );
        assert_eq!(
            settled.1, None,
            "a committed store must compare cleanly: {:?}",
            settled.1
        );
        assert!(!settled.2, "the recompute must have finished");
    }

    #[gpui::test]
    fn the_free_text_field_applies_a_revision_and_refuses_an_empty_one(
        cx: &mut gpui::TestAppContext,
    ) {
        diff_init(cx);
        let store = self_store("free-text");
        let (view, mut cx) = diff_mount!(cx, store.path().to_path_buf());
        diff_paint(&mut cx);
        view.update(cx, |view, cx| view.toggle_diff(cx));
        cx.run_until_parked();
        view.update(cx, |view, cx| view.open_diff_picker(PickerSide::From, cx));
        cx.run_until_parked();
        diff_paint(&mut cx);

        // An empty field is refused: nothing changes and the picker stays open.
        press_enter_in_revision_input(&view, &mut cx);
        let refused = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                let diff = view.diff.as_ref().expect("diff mode stays on");
                (diff.request.clone(), diff.picker)
            })
        });
        assert_eq!(
            refused.0,
            self_request(),
            "an empty revision must change nothing"
        );
        assert_eq!(
            refused.1,
            Some(PickerSide::From),
            "an empty revision must leave the picker open"
        );

        fill_revision_input(&view, "deadbeef", &mut cx);
        press_enter_in_revision_input(&view, &mut cx);
        let applied = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                let diff = view.diff.as_ref().expect("diff mode stays on");
                (
                    diff.request.clone(),
                    diff.picker,
                    diff.resolve_default,
                    diff.running,
                )
            })
        });
        assert_eq!(
            applied.0.from,
            DiffSide::Revision("deadbeef".to_string()),
            "Enter in the free-text field must apply the typed revision"
        );
        assert_eq!(applied.1, None, "applying a revision closes the picker");
        assert!(
            !applied.2,
            "an explicitly typed side is no longer a default to resolve"
        );
        assert!(applied.3, "applying a revision must recompute");
    }

    #[gpui::test]
    fn the_to_picker_disables_every_revision_and_refuses_a_revision_side(
        cx: &mut gpui::TestAppContext,
    ) {
        use gpui::test::TestWindowExt as _;
        if !git_available() {
            println!("skip: git is not on PATH");
            return;
        }
        diff_init(cx);
        let (store, head) = git_store("picker-to");
        let (view, mut cx) = diff_mount!(cx, store.path().to_path_buf());
        diff_paint(&mut cx);
        view.update(cx, |view, cx| view.toggle_diff(cx));
        cx.run_until_parked();
        view.update(cx, |view, cx| view.open_diff_picker(PickerSide::To, cx));
        cx.run_until_parked();
        diff_paint(&mut cx);

        let element = diff_element(&mut cx, &format!("diff-revision:{head}"));
        let paths = diff_paths(&mut cx);
        let element = element.unwrap_or_else(|| {
            panic!("the To picker must still paint its revision rows: {paths:?}")
        });
        assert_eq!(
            element.disabled(),
            Some(true),
            "a To-side revision row must be disabled"
        );
        assert_eq!(
            element.description(),
            Some("comparing against a revision is not available yet"),
            "a disabled To-side row explains why it cannot be chosen"
        );

        let before = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                let diff = view.diff.as_ref().expect("diff mode stays on");
                (diff.request.clone(), diff.picker, diff.generation)
            })
        });

        // A disabled row, the disabled free-text field and the method itself all refuse.
        cx.update(|window, cx| window.click(format!("diff-revision:{head}"), cx));
        fill_revision_input(&view, "deadbeef", &mut cx);
        press_enter_in_revision_input(&view, &mut cx);
        view.update(cx, |view, cx| {
            view.set_diff_side(
                PickerSide::To,
                DiffSide::Revision("deadbeef".to_string()),
                cx,
            );
        });

        let after = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                let diff = view.diff.as_ref().expect("diff mode stays on");
                (diff.request.clone(), diff.picker, diff.generation)
            })
        });
        assert_eq!(
            after.0, before.0,
            "the to side accepts only the working tree; nothing may change"
        );
        assert_eq!(
            after.1,
            Some(PickerSide::To),
            "a refused to-side revision leaves the picker open"
        );
        assert_eq!(
            after.2, before.2,
            "a refused to-side revision must not recompute"
        );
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
            view.detail_tab = DetailTab::Diff;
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
        let store = Store::new("impact-model");
        store.write(&decision(&pinned, "Pinned decision"));
        store.write(&connector(
            &connector_id,
            "Check",
            vec![deccy::record::Pin::new(pinned.clone(), "a".repeat(64))],
            Vec::new(),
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
        view.update(cx, |view, cx| {
            view.diff = Some(answered_state(result));
            view.detail_tab = DetailTab::Diff;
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
            view.detail_tab = DetailTab::Diff;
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
    fn escape_closes_an_open_picker_first_and_close_diff_closes_it_too(
        cx: &mut gpui::TestAppContext,
    ) {
        use gpui::test::TestWindowExt as _;
        diff_init(cx);
        let store = self_store("escape");
        let (view, mut cx) = diff_mount!(cx, store.path().to_path_buf());
        diff_paint(&mut cx);
        view.update(cx, |view, cx| {
            view.selected = Some(id('k'));
            view.toggle_diff(cx);
        });
        cx.run_until_parked();
        view.update(cx, |view, cx| view.open_diff_picker(PickerSide::From, cx));
        cx.run_until_parked();
        diff_paint(&mut cx);

        let opened = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                view.diff.as_ref().map(|diff| diff.picker)
            })
        });
        assert_eq!(opened, Some(Some(PickerSide::From)), "the picker is open");

        cx.update(|window, cx| window.press("escape", cx));
        let first = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                (
                    view.diff.as_ref().map(|diff| diff.picker),
                    view.selected.clone(),
                    view.filters_open,
                    view.settings_open,
                    view.diff.is_some(),
                )
            })
        });
        // `first.0` is `Option<Option<PickerSide>>`: the outer option is `view.diff`, the inner
        // one is the picker. Escape must close the picker while diff mode stays on, which is
        // `Some(None)` — `None` would require `view.diff == None` and contradict `first.4`.
        assert_eq!(
            first.0,
            Some(None),
            "Escape must close the open picker and keep diff mode on"
        );
        assert_eq!(
            first.1,
            Some(id('k')),
            "the first Escape closes the picker and does nothing else"
        );
        assert!(
            !first.2 && !first.3,
            "the first Escape must not touch the other menus: {first:?}"
        );
        assert!(first.4, "the first Escape must not leave diff mode");

        cx.update(|window, cx| window.press("escape", cx));
        let second = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                (view.selected.clone(), view.diff.is_some())
            })
        });
        assert_eq!(
            second.0, None,
            "the next Escape follows the normal chain and deselects"
        );
        assert!(second.1, "the second Escape must still not leave diff mode");

        view.update(cx, |view, cx| view.open_diff_picker(PickerSide::To, cx));
        let reopened = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                view.diff.as_ref().map(|diff| diff.picker)
            })
        });
        assert_eq!(reopened, Some(Some(PickerSide::To)), "the picker is open");

        view.update(cx, |view, cx| view.close_diff(cx));
        let closed = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                view.diff.as_ref().map(|diff| diff.picker)
            })
        });
        assert_eq!(closed, None, "close_diff must close an open picker too");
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
                picker: None,
                revisions: None,
                resolve_default: false,
            });
            view.detail_tab = DetailTab::Diff;
            // The in-flight compute can only refuse: no repository can read `deadbeef`.
            view.refresh_diff(cx);
            view.set_diff_side(PickerSide::From, DiffSide::WorkingTree, cx);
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
                picker: None,
                revisions: None,
                resolve_default: false,
            });
            view.detail_tab = DetailTab::Diff;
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

    #[test]
    fn diff_view_production_source_satisfies_the_picker_key_and_refresh_gates() {
        let production = production_source("diff_view.rs");
        for id in ["diff-from", "diff-to", "diff-swap"] {
            assert!(
                production.contains(&format!("Button::new(\"{id}\")")),
                "the diff tab header must render Button::new({id:?}): {production:?}"
            );
        }
        for button in button_segments(&production) {
            assert_eq!(
                tooltip_calls(button).len(),
                1,
                "every diff button must carry exactly one tooltip builder: {button:?}"
            );
        }
        for button in button_segments(&production) {
            let at = button
                .find(".label(")
                .unwrap_or_else(|| panic!("every diff button needs a visible label: {button:?}"));
            let label = call_source(button, at).to_lowercase();
            for shortcut in ["\u{2318}", "\u{2325}", "cmd-", "esc", "(r)", "(c)", "(,)"] {
                assert!(
                    !label.contains(shortcut),
                    "a diff button label must not spell the shortcut {shortcut:?}: {label:?}"
                );
            }
        }

        let picker = function_source(&production, "fn render_revision_picker(");
        for needle in ["Popover::new(", ".open(", ".on_open_change(", ".trigger("] {
            assert!(
                picker.contains(needle),
                "render_revision_picker must build a controlled Popover ({needle:?}): {picker:?}"
            );
        }

        let view = production_source("view.rs");
        let on_key = function_source(&view, "fn on_key(");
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
        let picker_at = arm
            .find("close_diff_picker(")
            .expect("the Escape arm must close an open picker");
        let selected_at = arm
            .find("self.selected = None")
            .expect("the Escape arm must still deselect when no picker is open");
        assert!(
            picker_at < selected_at,
            "Escape must close an open picker before anything else: {arm:?}"
        );

        let refresh = function_source(&view, "fn refresh_diff(");
        let bump_at = refresh
            .find("generation += 1")
            .expect("refresh_diff must bump the generation");
        let guard_at = refresh
            .find("diff_reload.request()")
            .expect("refresh_diff must keep its coalescing guard");
        assert!(
            bump_at < guard_at,
            "refresh_diff must bump the generation before the diff_reload.request() guard, so a \
             coalesced refresh still invalidates the in-flight answer: {refresh:?}"
        );
    }

    #[gpui::test]
    fn the_picker_says_it_is_listing_and_then_paints_the_listers_refusal(
        cx: &mut gpui::TestAppContext,
    ) {
        diff_init(cx);
        let store = self_store("listing");
        let (view, mut cx) = diff_mount!(cx, store.path().to_path_buf());
        diff_paint(&mut cx);
        view.update(cx, |view, cx| view.toggle_diff(cx));
        cx.run_until_parked();
        view.update(cx, |view, cx| view.open_diff_picker(PickerSide::From, cx));
        // The lister has not answered yet: the picker says so instead of showing nothing.
        diff_paint(&mut cx);
        let texts = diff_painted_texts(&mut cx);
        assert!(
            texts
                .iter()
                .any(|text| text.contains("listing revisions\u{2026}")),
            "a picker whose lister is still running must say so: {texts:?}"
        );

        view.update(cx, |view, cx| {
            if let Some(diff) = view.diff.as_mut() {
                diff.revisions = Some(Err(
                    "git log --format=%H%x09%s -n 50 failed: fatal: not a repository".to_string(),
                ));
            }
            cx.notify();
        });
        diff_paint(&mut cx);
        let texts = diff_painted_texts(&mut cx);
        assert!(
            texts
                .iter()
                .any(|text| text.contains("fatal: not a repository")),
            "a refused listing must paint the lister's own text: {texts:?}"
        );
    }

    // -----------------------------------------------------------------------------------------
    // Judge round: adversarial pins for the pickers, the coalescing slot and the tab body.

    /// A running state with no answer yet, for probes that only care about request bookkeeping.
    fn running_state(request: DiffRequest, resolve_default: bool) -> DiffState {
        DiffState {
            request,
            result: None,
            error: None,
            running: true,
            generation: 0,
            overlay: true,
            picker: None,
            revisions: None,
            resolve_default,
        }
    }

    /// The picker the mounted view holds; the outer option is `view.diff`.
    fn mounted_picker(
        view: &gpui::Entity<AppView>,
        cx: &mut gpui::VisualTestContext,
    ) -> Option<Option<PickerSide>> {
        cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                view.diff.as_ref().map(|diff| diff.picker)
            })
        })
    }

    /// Focus the revision picker's free-text field and press Escape inside it.
    fn press_escape_in_revision_input(
        view: &gpui::Entity<AppView>,
        cx: &mut gpui::VisualTestContext,
    ) {
        use gpui::test::TestWindowExt as _;
        use gpui::Focusable as _;
        cx.update(|window, cx| {
            let handle = view.read_with(cx, |view: &AppView, cx| {
                view.diff_revision_input.read(cx).focus_handle(cx)
            });
            window.focus(&handle, cx);
            window.press("escape", cx);
        });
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
            view.set_diff_side(PickerSide::From, DiffSide::Revision(head.clone()), cx);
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
    fn the_picker_trigger_opens_and_closes_and_switches_sides_and_escape_works_from_the_field(
        cx: &mut gpui::TestAppContext,
    ) {
        use gpui::test::TestWindowExt as _;
        diff_init(cx);
        let store = self_store("trigger");
        let (view, mut cx) = diff_mount!(cx, store.path().to_path_buf());
        diff_paint(&mut cx);
        view.update(cx, |view, cx| {
            view.selected = Some(id('k'));
            view.toggle_diff(cx);
        });
        cx.run_until_parked();
        diff_paint(&mut cx);

        cx.update(|window, cx| window.click("diff-from", cx));
        assert_eq!(
            mounted_picker(&view, &mut cx),
            Some(Some(PickerSide::From)),
            "the trigger opens its own side"
        );

        cx.update(|window, cx| window.click("diff-to", cx));
        assert_eq!(
            mounted_picker(&view, &mut cx),
            Some(Some(PickerSide::To)),
            "the other trigger takes the picker over"
        );

        cx.update(|window, cx| window.click("diff-to", cx));
        assert_eq!(
            mounted_picker(&view, &mut cx),
            Some(None),
            "clicking the open trigger again closes the picker"
        );

        // Escape while the popover itself holds the focus (the state a real trigger click
        // leaves behind) closes the picker.
        cx.update(|window, cx| window.click("diff-from", cx));
        assert_eq!(
            mounted_picker(&view, &mut cx),
            Some(Some(PickerSide::From)),
            "the trigger reopens its own side"
        );
        cx.update(|window, cx| window.press("escape", cx));
        assert_eq!(
            mounted_picker(&view, &mut cx),
            Some(None),
            "Escape with the popover holding focus closes the picker"
        );

        // Escape with the free-text field focused must still close the picker and nothing else.
        view.update(cx, |view, cx| view.open_diff_picker(PickerSide::From, cx));
        diff_paint(&mut cx);
        fill_revision_input(&view, "deadbeef", &mut cx);
        press_escape_in_revision_input(&view, &mut cx);
        let after = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                (
                    view.diff.as_ref().map(|diff| diff.picker),
                    view.selected.clone(),
                    view.diff.is_some(),
                    view.diff
                        .as_ref()
                        .map(|diff| diff.request.from.clone())
                        .unwrap_or(DiffSide::WorkingTree),
                )
            })
        });
        assert_eq!(
            after.0,
            Some(None),
            "Escape inside the popover closes the picker: {after:?}"
        );
        assert_eq!(
            after.1,
            Some(id('k')),
            "Escape inside the popover must not deselect: {after:?}"
        );
        assert!(
            after.2,
            "Escape inside the popover keeps diff mode: {after:?}"
        );
        assert_eq!(
            after.3,
            DiffSide::WorkingTree,
            "Escape inside the popover must not apply the typed text: {after:?}"
        );
    }

    #[gpui::test]
    fn set_diff_side_refuses_whitespace_only_and_stores_a_revision_with_spaces(
        cx: &mut gpui::TestAppContext,
    ) {
        diff_init(cx);
        let store = self_store("side-values");
        let (view, cx) = diff_mount!(cx, store.path().to_path_buf());
        diff_paint(cx);

        view.update(cx, |view, cx| {
            view.diff = Some(running_state(self_request(), true));
            view.detail_tab = DetailTab::Diff;
            view.open_diff_picker(PickerSide::From, cx);
            view.set_diff_side(
                PickerSide::From,
                DiffSide::Revision("   \u{9}\n ".to_string()),
                cx,
            );
        });
        let refused = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                let diff = view.diff.as_ref().expect("diff mode stays on");
                (
                    diff.request.clone(),
                    diff.picker,
                    diff.generation,
                    diff.running,
                    diff.resolve_default,
                )
            })
        });
        assert_eq!(
            refused.0,
            self_request(),
            "a whitespace-only revision names nothing: {refused:?}"
        );
        assert_eq!(
            refused.1,
            Some(PickerSide::From),
            "a refused side leaves the picker open: {refused:?}"
        );
        assert_eq!(
            refused.2, 0,
            "a refused side must not recompute: {refused:?}"
        );
        assert!(refused.3, "the pending compute is untouched: {refused:?}");
        assert!(
            refused.4,
            "a refused side must not consume the default resolution: {refused:?}"
        );

        view.update(cx, |view, cx| {
            view.set_diff_side(
                PickerSide::From,
                DiffSide::Revision("abc def".to_string()),
                cx,
            );
        });
        let applied = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                let diff = view.diff.as_ref().expect("diff mode stays on");
                (
                    diff.request.clone(),
                    diff.picker,
                    diff.generation,
                    diff.running,
                    diff.resolve_default,
                )
            })
        });
        assert_eq!(
            applied.0.from,
            DiffSide::Revision("abc def".to_string()),
            "a revision with an interior space is a revision: {applied:?}"
        );
        assert_eq!(
            applied.1, None,
            "an accepted side closes the picker: {applied:?}"
        );
        assert!(applied.2 > 0, "an accepted side recomputes: {applied:?}");
        assert!(
            applied.3,
            "an accepted side marks the compute running: {applied:?}"
        );
        assert!(
            !applied.4,
            "an accepted side stops resolving the default: {applied:?}"
        );
    }

    #[gpui::test]
    fn set_diff_side_without_diff_mode_writes_nothing_and_the_same_value_still_recomputes(
        cx: &mut gpui::TestAppContext,
    ) {
        diff_init(cx);
        let store = self_store("side-noop");
        let (view, cx) = diff_mount!(cx, store.path().to_path_buf());
        diff_paint(cx);

        view.update(cx, |view, cx| {
            view.set_diff_side(
                PickerSide::From,
                DiffSide::Revision("deadbeef".to_string()),
                cx,
            );
            view.set_diff_side(PickerSide::To, DiffSide::WorkingTree, cx);
            view.open_diff_picker(PickerSide::From, cx);
            view.close_diff_picker(cx);
        });
        let quiet = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                (
                    view.diff.is_some(),
                    view.diff_task.is_some(),
                    view.diff_revisions_task.is_some(),
                    view.diff_reload.reloading,
                    view.diff_reload.again,
                )
            })
        });
        assert_eq!(
            quiet,
            (false, false, false, false, false),
            "no diff mode means no state, no task and a free slot: {quiet:?}"
        );
        cx.run_until_parked();
        let still =
            cx.update(|_, app| view.read_with(app, |view: &AppView, _| view.diff.is_some()));
        assert!(!still, "a late listing must not resurrect diff mode");

        // Choosing the value the side already holds is still a choice, so it recomputes.
        view.update(cx, |view, cx| {
            view.diff = Some(running_state(
                DiffRequest {
                    from: DiffSide::Revision("deadbeef".to_string()),
                    to: DiffSide::WorkingTree,
                },
                false,
            ));
            view.detail_tab = DetailTab::Diff;
            view.set_diff_side(
                PickerSide::From,
                DiffSide::Revision("deadbeef".to_string()),
                cx,
            );
        });
        let again = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                let diff = view.diff.as_ref().expect("diff mode stays on");
                (
                    diff.request.from.clone(),
                    diff.generation,
                    diff.running,
                    view.diff_task.is_some(),
                )
            })
        });
        assert_eq!(again.0, DiffSide::Revision("deadbeef".to_string()));
        assert_eq!(
            again.1, 1,
            "the same value still bumps the generation: {again:?}"
        );
        assert!(
            again.2 && again.3,
            "the same value still recomputes: {again:?}"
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
            view.detail_tab = DetailTab::Diff;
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
            view.detail_tab = DetailTab::Diff;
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
            view.detail_tab = DetailTab::Diff;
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
                "prose 0 \u{2192} 1 bytes".to_string(),
                "claim + my dir/a file.md \u{65e5}\u{672c}\u{8a9e}\u{65e5}\u{672c}\u{8a9e}\u{65e5}\u{672c}"
                    .to_string(),
                "pin + tail \u{65e5}\u{672c}\u{8a9e}\u{65e5}\u{672c}\u{8a9e} abc".to_string(),
            ],
            "an abbreviation is counted in characters, so a multi-byte id is never split"
        );
        assert_eq!(
            summarize(&node),
            "kind, type, title, rationale, prose, claims +1, pins +1",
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
    fn a_big_result_and_fifty_revisions_paint_every_row_id_exactly_once(
        cx: &mut gpui::TestAppContext,
    ) {
        diff_init(cx);
        let store = self_store("big-result");
        let (view, mut cx) = diff_mount!(cx, store.path().to_path_buf());
        let result = big_result(120, 80, 200);
        let revisions = (0..50)
            .map(|index| deccy::vcs::Change {
                revision: format!("{:040x}", index),
                description: format!("revision {index}"),
                change_id: None,
            })
            .collect::<Vec<_>>();
        view.update(cx, |view, cx| {
            view.diff = Some(answered_state(result.clone()));
            view.detail_tab = DetailTab::Diff;
            if let Some(diff) = view.diff.as_mut() {
                diff.picker = Some(PickerSide::From);
                diff.revisions = Some(Ok(revisions.clone()));
            }
            cx.notify();
        });
        diff_paint(&mut cx);

        let mut ids: Vec<String> = Vec::new();
        for entry in &result.graph.added {
            ids.push(format!("diff-node:{}", entry.id));
        }
        for entry in &result.graph.removed {
            ids.push(format!("diff-node:{}", entry.id));
        }
        for entry in &result.graph.changed {
            ids.push(format!("diff-node:{}", entry.id));
        }
        for change in &revisions {
            ids.push(format!("diff-revision:{}", change.revision));
        }
        ids.push("diff-impact-title".to_string());
        ids.push("diff-impact:stale".to_string());
        ids.push("diff-added-title".to_string());
        ids.push("diff-removed-title".to_string());
        ids.push("diff-changed-title".to_string());
        ids.push("diff-from".to_string());
        ids.push("diff-to".to_string());
        ids.push("diff-swap".to_string());
        ids.push("diff-refresh".to_string());
        ids.push("diff-close".to_string());
        ids.push("diff-working-tree:from".to_string());

        // `try_find` panics on an ambiguous id, so a duplicate row id fails here.
        for id in &ids {
            let element = diff_element(&mut cx, id);
            assert!(
                element.is_some(),
                "the tab must paint {id:?} exactly once; registered: {:?}",
                diff_paths(&mut cx)
            );
        }

        let texts = diff_painted_texts(&mut cx);
        assert!(
            texts.iter().any(|text| text == "added 120"),
            "the added section counts its rows: {texts:?}"
        );
        assert!(
            texts.iter().any(|text| text == "removed 80"),
            "the removed section counts its rows"
        );
        assert!(
            texts.iter().any(|text| text == "changed 200"),
            "the changed section counts its rows"
        );
    }

    #[gpui::test]
    fn the_tab_body_paints_its_sections_top_to_bottom_in_the_contract_order(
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
            view.detail_tab = DetailTab::Diff;
            view.selected = Some(changed_id.clone());
            cx.notify();
        });
        diff_paint(&mut cx);

        let order = [
            "diff-impact-title",
            "diff-added-title",
            "diff-removed-title",
            "diff-changed-title",
            "diff-changes-title",
        ];
        let mut previous = f32::MIN;
        for id in order {
            let element = diff_element(&mut cx, id)
                .unwrap_or_else(|| panic!("the tab must paint {id:?}: {:?}", diff_paths(&mut cx)));
            let top = f32::from(element.bounds().origin.y);
            assert!(
                top > previous,
                "{id} must paint below the section before it (top {top} <= {previous})"
            );
            previous = top;
        }

        // One scroll owner holds the status line and every section.
        let status = diff_element(&mut cx, "diff-status").expect("the status line is painted");
        assert!(
            f32::from(status.bounds().origin.y) < previous,
            "the status line paints above every section"
        );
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
            view.detail_tab = DetailTab::Diff;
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
            view.detail_tab = DetailTab::Diff;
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

    #[gpui::test]
    fn closing_diff_with_an_open_picker_and_a_listing_in_flight_writes_nothing(
        cx: &mut gpui::TestAppContext,
    ) {
        diff_init(cx);
        let store = self_store("close-listing");
        let (view, cx) = diff_mount!(cx, store.path().to_path_buf());
        diff_paint(cx);
        view.update(cx, |view, cx| {
            view.toggle_diff(cx);
            view.open_diff_picker(PickerSide::From, cx);
        });
        let open = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                (
                    view.diff.is_some(),
                    view.diff_task.is_some(),
                    view.diff_revisions_task.is_some(),
                )
            })
        });
        assert_eq!(
            open,
            (true, true, true),
            "both tasks are in flight: {open:?}"
        );

        view.update(cx, |view, cx| view.close_diff(cx));
        let closed = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                (
                    view.diff.is_some(),
                    view.diff_task.is_some(),
                    view.diff_revisions_task.is_some(),
                    view.diff_reload.reloading,
                    view.diff_reload.again,
                    view.detail_tab == DetailTab::Details,
                )
            })
        });
        assert_eq!(
            closed,
            (false, false, false, false, false, true),
            "close_diff drops the state, both tasks and the slot: {closed:?}"
        );

        cx.run_until_parked();
        let after = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                (
                    view.diff.is_some(),
                    view.runs.len(),
                    view.notice.clone(),
                    view.drawer_open,
                )
            })
        });
        assert_eq!(
            after,
            (false, 0, None, false),
            "a cancelled compute and a cancelled listing write nothing: {after:?}"
        );
    }

    #[gpui::test]
    fn opening_a_picker_twice_and_then_the_other_side_lists_once_and_keeps_one_picker_open(
        cx: &mut gpui::TestAppContext,
    ) {
        diff_init(cx);
        let store = self_store("open-twice");
        let (view, mut cx) = diff_mount!(cx, store.path().to_path_buf());
        diff_paint(cx);
        view.update(cx, |view, cx| {
            view.diff = Some(running_state(self_request(), false));
            view.detail_tab = DetailTab::Diff;
            view.open_diff_picker(PickerSide::From, cx);
            view.open_diff_picker(PickerSide::From, cx);
            view.open_diff_picker(PickerSide::To, cx);
        });
        let opened = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                let diff = view.diff.as_ref().expect("diff mode stays on");
                (
                    diff.picker,
                    diff.revisions.is_none(),
                    view.diff_revisions_task.is_some(),
                )
            })
        });
        assert_eq!(
            opened,
            (Some(PickerSide::To), true, true),
            "the last opener wins and the listing is still in flight: {opened:?}"
        );

        cx.run_until_parked();
        let listed = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                let diff = view.diff.as_ref().expect("diff mode stays on");
                (
                    diff.picker,
                    diff.revisions.clone(),
                    view.diff_revisions_task.is_some(),
                )
            })
        });
        assert_eq!(listed.0, Some(PickerSide::To), "{listed:?}");
        assert_eq!(
            listed.1,
            Some(Ok(Vec::new())),
            "a store with no repository lists no revision and no refusal: {listed:?}"
        );
        assert!(!listed.2, "the listing task must be released: {listed:?}");

        // Reopening must not start a second listing.
        view.update(cx, |view, cx| view.open_diff_picker(PickerSide::From, cx));
        let reopened = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                (
                    view.diff.as_ref().and_then(|diff| diff.picker),
                    view.diff_revisions_task.is_some(),
                )
            })
        });
        assert_eq!(
            reopened,
            (Some(PickerSide::From), false),
            "a remembered listing is never fetched twice: {reopened:?}"
        );

        view.update(cx, |view, cx| view.close_diff_picker(cx));
        assert_eq!(
            mounted_picker(&view, &mut cx),
            Some(None),
            "close_diff_picker closes whichever side is open"
        );
    }

    #[gpui::test]
    fn enter_in_the_revision_field_applies_a_very_long_revision_and_never_reaches_the_root(
        cx: &mut gpui::TestAppContext,
    ) {
        diff_init(cx);
        let store = self_store("long-revision");
        let (view, mut cx) = diff_mount!(cx, store.path().to_path_buf());
        diff_paint(&mut cx);
        view.update(cx, |view, cx| {
            view.selected = Some(id('k'));
            view.toggle_diff(cx);
        });
        cx.run_until_parked();
        view.update(cx, |view, cx| view.open_diff_picker(PickerSide::From, cx));
        diff_paint(&mut cx);

        let before = cx.update(|_, app| view.read_with(app, |view: &AppView, _| view.viewport));
        let long = "r".repeat(4096);
        fill_revision_input(&view, &long, &mut cx);
        press_enter_in_revision_input(&view, &mut cx);
        let applied = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                let diff = view.diff.as_ref().expect("diff mode stays on");
                (
                    diff.request.from.clone(),
                    diff.picker,
                    view.viewport,
                    view.selected.clone(),
                )
            })
        });
        assert_eq!(
            applied.0,
            DiffSide::Revision(long),
            "a very long revision is applied verbatim"
        );
        assert_eq!(applied.1, None, "applying closes the picker: {applied:?}");
        assert_eq!(
            applied.2, before,
            "Enter in the field must never reach the root and centre the graph: {applied:?}"
        );
        assert_eq!(applied.3, Some(id('k')), "the selection is untouched");
    }

    // -----------------------------------------------------------------------------------------
    // Judge round 2: adversarial pins for the field-focused Escape path and for `node_row` after
    // the `NodeRowText` refactor.

    /// Everything one Escape could plausibly touch, rendered as one comparable string.
    /// `with_selection` is false for the probes that must not pin which way a swallowed Escape
    /// falls.
    fn escape_probe_state(
        view: &gpui::Entity<AppView>,
        cx: &mut gpui::VisualTestContext,
        with_selection: bool,
    ) -> String {
        cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                let selection = if with_selection {
                    format!("selected={:?} ", view.selected.clone())
                } else {
                    String::new()
                };
                format!(
                    "picker={:?} diff={} {selection}filters={} settings={} search_active={} \
                     search_query={:?} editor={} hide_connectors={} notice={:?} from={:?} to={:?} \
                     typed={:?} revisions={:?} diff_tab={}",
                    view.diff.as_ref().map(|diff| diff.picker),
                    view.diff.is_some(),
                    view.filters_open,
                    view.settings_open,
                    view.search.active,
                    view.search.query.clone(),
                    view.editor.is_some(),
                    view.hide_connectors,
                    view.notice.clone(),
                    view.diff.as_ref().map(|diff| diff.request.from.clone()),
                    view.diff.as_ref().map(|diff| diff.request.to.clone()),
                    view.diff_revision_input.read(app).value().to_string(),
                    view.diff.as_ref().map(|diff| diff.revisions.is_some()),
                    view.detail_tab == DetailTab::Diff,
                )
            })
        })
    }

    /// Focus the picker's free-text field and press `key` inside it.
    fn press_in_revision_input(
        view: &gpui::Entity<AppView>,
        key: &str,
        cx: &mut gpui::VisualTestContext,
    ) {
        use gpui::test::TestWindowExt as _;
        use gpui::Focusable as _;
        cx.update(|window, cx| {
            let handle = view.read_with(cx, |view: &AppView, cx| {
                view.diff_revision_input.read(cx).focus_handle(cx)
            });
            window.focus(&handle, cx);
            window.press(key, cx);
        })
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
    fn escape_in_the_from_field_closes_only_the_picker_and_the_next_escape_deselects(
        cx: &mut gpui::TestAppContext,
    ) {
        use gpui::test::TestWindowExt as _;
        diff_init(cx);
        let store = self_store("field-escape-from");
        let (view, cx) = diff_mount!(cx, store.path().to_path_buf());
        diff_paint(cx);
        view.update(cx, |view, cx| {
            view.selected = Some(id('k'));
            view.toggle_diff(cx);
        });
        cx.run_until_parked();
        view.update(cx, |view, cx| view.open_diff_picker(PickerSide::From, cx));
        diff_paint(cx);
        fill_revision_input(&view, "deadbeef", cx);

        let before = escape_probe_state(&view, cx, true);
        assert!(
            before.contains("picker=Some(Some(From))"),
            "the picker must be open before the probe: {before}"
        );
        press_in_revision_input(&view, "escape", cx);
        let after = escape_probe_state(&view, cx, true);
        assert_eq!(
            after,
            before.replace("picker=Some(Some(From))", "picker=Some(None)"),
            "Escape with the field focused must close the picker and move nothing else"
        );
        assert!(
            after.contains("typed=\"deadbeef\"") && after.contains("from=Some(WorkingTree)"),
            "Escape must leave the typed text unapplied: {after}"
        );

        // The next Escape must fall through to the normal chain and deselect — not "close the
        // picker again", and not leave diff mode.
        cx.update(|window, cx| window.press("escape", cx));
        let second = escape_probe_state(&view, cx, true);
        assert_eq!(
            second,
            after.replace(&format!("selected={:?}", Some(id('k'))), "selected=None"),
            "the second Escape must deselect and change nothing else: {second}"
        );
    }

    #[gpui::test]
    fn escape_in_the_disabled_to_field_closes_only_the_picker_and_enter_still_refuses(
        cx: &mut gpui::TestAppContext,
    ) {
        diff_init(cx);
        let store = self_store("field-escape-to");
        let (view, cx) = diff_mount!(cx, store.path().to_path_buf());
        diff_paint(cx);
        view.update(cx, |view, cx| {
            view.selected = Some(id('k'));
            view.toggle_diff(cx);
        });
        cx.run_until_parked();
        view.update(cx, |view, cx| view.open_diff_picker(PickerSide::To, cx));
        diff_paint(cx);
        fill_revision_input(&view, "deadbeef", cx);

        let before = escape_probe_state(&view, cx, true);
        assert!(
            before.contains("picker=Some(Some(To))"),
            "the to picker must be open before the probe: {before}"
        );

        // Enter in the disabled `to` field still applies nothing and keeps the picker open.
        press_in_revision_input(&view, "enter", cx);
        let entered = escape_probe_state(&view, cx, true);
        assert_eq!(
            entered, before,
            "Enter in the to field must change nothing at all: {entered}"
        );

        // Escape still reaches the wrapper around the disabled field.
        press_in_revision_input(&view, "escape", cx);
        let after = escape_probe_state(&view, cx, true);
        assert_eq!(
            after,
            before.replace("picker=Some(Some(To))", "picker=Some(None)"),
            "Escape in the disabled to field must close the picker and move nothing else"
        );
    }

    #[gpui::test]
    fn escape_in_the_field_leaves_search_filters_settings_and_an_open_editor_alone(
        cx: &mut gpui::TestAppContext,
    ) {
        diff_init(cx);
        let store = self_store("field-escape-others");
        let (view, cx) = diff_mount!(cx, store.path().to_path_buf());
        diff_paint(cx);
        view.update(cx, |view, cx| {
            view.selected = Some(id('k'));
            view.toggle_diff(cx);
        });
        cx.run_until_parked();

        let note = store.path().join("note.md");
        fs::write(&note, "hello\n").expect("write an editable file");
        cx.update(|window, cx| {
            view.update(cx, |view, cx| view.open_editor(note.clone(), window, cx));
        });
        view.update(cx, |view, cx| {
            view.search.active = true;
            view.search.query = "only".to_string();
            view.filters_open = true;
            view.settings_open = true;
            view.open_diff_picker(PickerSide::From, cx);
        });
        diff_paint(cx);

        let before = escape_probe_state(&view, cx, true);
        for needle in [
            "picker=Some(Some(From))",
            "search_active=true",
            "search_query=\"only\"",
            "filters=true",
            "settings=true",
            "editor=true",
        ] {
            assert!(
                before.contains(needle),
                "the probe must start with {needle:?} set: {before}"
            );
        }

        press_in_revision_input(&view, "escape", cx);
        let after = escape_probe_state(&view, cx, true);
        assert_eq!(
            after,
            before.replace("picker=Some(Some(From))", "picker=Some(None)"),
            "Escape with the field focused must not close search, the editor, the filters or \
             the settings: {after}"
        );
    }

    #[gpui::test]
    fn a_field_escape_with_the_picker_closed_or_with_diff_mode_off_resurrects_nothing(
        cx: &mut gpui::TestAppContext,
    ) {
        diff_init(cx);
        let store = self_store("field-escape-stale");
        let (view, cx) = diff_mount!(cx, store.path().to_path_buf());
        diff_paint(cx);
        view.update(cx, |view, cx| {
            view.selected = Some(id('k'));
            view.toggle_diff(cx);
        });
        cx.run_until_parked();

        // The picker opens and then closes underneath a field that still holds focus.
        view.update(cx, |view, cx| view.open_diff_picker(PickerSide::From, cx));
        diff_paint(cx);
        view.update(cx, |view, cx| view.close_diff_picker(cx));
        diff_paint(cx);
        let closed = escape_probe_state(&view, cx, false);
        assert!(
            closed.contains("picker=Some(None)") && closed.contains("diff=true"),
            "the picker must be closed with diff mode on: {closed}"
        );
        press_in_revision_input(&view, "escape", cx);
        let after = escape_probe_state(&view, cx, false);
        assert_eq!(
            after, closed,
            "a stale field focus must not reopen, close or resurrect any diff state: {after}"
        );

        // Diff mode off entirely: the handler must not create anything.
        view.update(cx, |view, cx| view.close_diff(cx));
        diff_paint(cx);
        let off = escape_probe_state(&view, cx, false);
        assert!(off.contains("diff=false"), "{off}");
        press_in_revision_input(&view, "escape", cx);
        let off_after = escape_probe_state(&view, cx, false);
        assert_eq!(
            off_after, off,
            "with diff mode off a stale field focus must resurrect nothing: {off_after}"
        );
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
            view.detail_tab = DetailTab::Diff;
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
            picker: None,
            revisions: None,
            resolve_default: false,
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
            view.detail_tab = DetailTab::Diff;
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
            view.detail_tab = DetailTab::Diff;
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
            view.set_diff_side(PickerSide::From, DiffSide::WorkingTree, cx);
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
            view.detail_tab = DetailTab::Diff;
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
        store.write(&connector(
            &check,
            "Check",
            vec![deccy::record::Pin::new(gone.clone(), zero.clone())],
            Vec::new(),
        ));
        store.write(&decision(&stays, "Stays"));
        store.write(&decision(&added, "Brand new"));
        store.write(&decision(&changed, "After"));

        let (view, mut cx) = diff_mount!(cx, store.path().to_path_buf());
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
            Vec::new(),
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
            view.detail_tab = DetailTab::Diff;
            view.apply_diff(0, self_request(), Ok(result.clone()), cx);
            cx.notify();
        });
        diff_paint(&mut cx);
        assert!(
            diff_element(&mut cx, &format!("ghost-missing-{gone}")).is_none(),
            "the removed card replaces the ghost the working tree drew: {:?}",
            diff_paths(&mut cx)
        );

        // The canvas itself records no text and no element: the chips, the borders and the
        // dashed outline are gated at source level instead.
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
            card.contains("card_chips("),
            "the card block must build its chip list from card_chips(: {card:?}"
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
            card.contains("*theme::OK"),
            "an added card's border is theme::OK: {card:?}"
        );
        assert!(
            card.contains("*theme::DANGER"),
            "a removed card's border and title are theme::DANGER: {card:?}"
        );

        let selected_at = card
            .find("view.selected.as_deref() == Some(card.id.as_str())")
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
            pane[..ghosts_at].contains("*theme::DANGER"),
            "an edge with a removed endpoint is drawn in theme::DANGER"
        );
        let draws_at = pane
            .find("let draws = CanvasDraws {")
            .expect("canvas draws in render_pane");
        assert!(
            pane[ghosts_at..draws_at].contains("diff_mark("),
            "a dashed theme::DANGER outline must be painted around a removed card's screen rect"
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
        let chips_at = card
            .find("card_chips(")
            .expect("the card block must call card_chips(");
        let selected_at = card
            .find("view.selected.as_deref() == Some(card.id.as_str())")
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
            chips_at < handler_at,
            "card_chips must be built in the card render block before the handler"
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
        let body = function_source(&tab, "fn diff_body(");
        assert!(
            body.contains("view.model"),
            "impact rows select by the displayed-model rule: {body:?}"
        );
        assert!(
            !body.contains("view.working_model()"),
            "impact rows must not read the working-tree model: {body:?}"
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

        diff_paint(&mut cx);
        let texts = diff_painted_texts(&mut cx);
        assert!(
            texts.iter().any(|text| text == "validate"),
            "a dropped selection must leave the store-wide actions painted: {texts:?}"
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
    fn the_diff_tab_header_wraps_so_every_button_stays_inside_the_rail(
        cx: &mut gpui::TestAppContext,
    ) {
        diff_init(cx);
        let store = self_store("judge-header");
        let (view, mut cx) = diff_mount!(cx, store.path().to_path_buf());
        view.update(cx, |view, cx| {
            view.diff = Some(DiffState {
                request: self_request(),
                result: None,
                error: None,
                running: true,
                generation: 0,
                overlay: true,
                picker: None,
                revisions: None,
                resolve_default: false,
            });
            view.detail_tab = DetailTab::Diff;
            cx.notify();
        });
        diff_paint(&mut cx);

        let viewport = cx.update(|window, _| window.viewport_size());
        let rail_left = f32::from(viewport.width) - crate::theme::RIGHT_W;
        let mut rows: Vec<f32> = Vec::new();
        for id in [
            "diff-from",
            "diff-to",
            "diff-swap",
            "diff-refresh",
            "diff-close",
        ] {
            let element =
                diff_element(&mut cx, id).unwrap_or_else(|| panic!("the header must paint {id}"));
            let bounds = element.bounds();
            assert!(
                element.visible(),
                "{id} must be visible at the default rail width"
            );
            let left = f32::from(bounds.origin.x);
            let right = left + f32::from(bounds.size.width);
            assert!(
                left >= rail_left - 1.,
                "{id} must start inside the rail ({left} vs rail left {rail_left})"
            );
            assert!(
                right <= f32::from(viewport.width) + 1.,
                "{id} must end inside the window ({right})"
            );
            let top = f32::from(bounds.origin.y);
            if !rows.iter().any(|row| (row - top).abs() < 1.) {
                rows.push(top);
            }
        }
        assert!(
            rows.len() >= 2,
            "the header must wrap onto a second row rather than overflow: {rows:?}"
        );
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
                "rationale/gone.md",
                b"gone prose\n",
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
            after, before,
            "a card the new projection still holds keeps its selection and its extras"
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
}
