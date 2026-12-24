//! Diff mode: the left pane (history + changelist) and the centre text-diff
//! viewer.
//!
//! Both are pure projections of [`AppState`]: the pane never reads a file or
//! runs a VCS command itself, it only renders what the background jobs in
//! `crate::background` landed. Marks, sides and the opened fact come from the
//! answered [`crate::diff_engine::DiffResult`].

use std::borrow::Cow;

use rune::tok::type_;
use rune::{col, el, row, text, Color, El, ScrollSpec};

use crate::app_state::{AppState, DiffTarget, TextDiffStatus};
use crate::diff_engine::{DiffSide, LineKind, Mark, MAX_TEXT_BYTES};

use super::theme::Theme;
use super::vcs_graph::{self, ROW_H};
use super::widgets::{
    button, compact_button, divider, section_heading, ButtonVariant,
};

fn mark_slug(mark: Mark) -> &'static str {
    match mark {
        Mark::Added => "added",
        Mark::Changed => "changed",
        Mark::Removed => "removed",
    }
}

fn mark_glyph(mark: Mark) -> &'static str {
    match mark {
        Mark::Added => "+",
        Mark::Changed => "~",
        Mark::Removed => "−",
    }
}

fn mark_color(mark: Mark, t: &Theme) -> rune::Color {
    match mark {
        Mark::Added => t.ok,
        Mark::Changed => t.warn,
        Mark::Removed => t.danger,
    }
}

fn side_label(side: &DiffSide) -> String {
    match side {
        DiffSide::WorkingTree => "working tree".to_string(),
        DiffSide::Revision(revision) => revision.chars().take(8).collect(),
    }
}

/// The left rail in diff mode.
pub fn diff_pane(state: &AppState, t: &Theme) -> El {
    let pane = col()
        .key("diff-mode")
        .instant_changes()
        .w_full()
        .h_full()
        .min_h(0.0)
        .gap(6.0)
        .padding(8.0)
        .radius(t.radius_md)
        .fill(t.surface_overlay)
        .border(1.0, t.border)
        .child(header(state, t))
        .child(side_toggles(state, t))
        .child(match state.diff.marker {
            Some(marker) => text(format!(
                "relocating {} marker — click a change",
                match marker {
                    DiffTarget::From => "from",
                    DiffTarget::To => "to",
                }
            ))
            .key("diff-marker")
            .font(type_::MONO_CAPTION)
            .color(t.accent),
            None => el().key("diff-marker").h(0.0),
        })
        .child(section_heading("history", t).key("diff-history-heading"))
        .child(history(state, t))
        .child(divider(t).key("diff-divider"))
        .child(changelist(state, t));
    pane
}

fn header(_state: &AppState, t: &Theme) -> El {
    row()
        .key("diff-header")
        .w_full()
        .min_w(0.0)
        .items_center()
        .gap(6.0)
        .child(section_heading("diff", t).grow(1.0))
        .child(
            button("↻", ButtonVariant::Icon, t)
                .key("diff-refresh")
                .label("refresh compare")
                .on_press(|s: &mut AppState| {
                    s.diff.history_generation += 1;
                    s.diff.history_loading = true;
                    crate::background::start_diff_history(s);
                    crate::background::start_diff_compute(s);
                }),
        )
        .child(
            button("✕", ButtonVariant::Icon, t)
                .key("diff-close")
                .label("close compare")
                .on_press(|s: &mut AppState| s.close_diff()),
        )
}

fn side_toggles(state: &AppState, t: &Theme) -> El {
    let from_armed = state.diff.marker == Some(DiffTarget::From);
    let to_armed = state.diff.marker == Some(DiffTarget::To);
    // Stack From and To on separate rows: the overlay can shrink to 120px
    // when the right rail is widened, and a single four-control row leaves
    // each side selector only a few pixels of label text.
    col()
        .key("diff-sides")
        .w_full()
        .min_w(0.0)
        .gap(4.0)
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .items_center()
                .gap(4.0)
                .child(
                    compact_button(
                        &format!("From · {}", side_label(&state.diff.from)),
                        if from_armed {
                            ButtonVariant::Primary
                        } else {
                            ButtonVariant::Secondary
                        },
                        t,
                    )
                    .key("diff-side-from")
                    .label("choose compare From side")
                    .min_w(0.0)
                    .grow(1.0)
                    .on_press(|s: &mut AppState| {
                        s.diff.marker = if s.diff.marker == Some(DiffTarget::From) {
                            None
                        } else {
                            Some(DiffTarget::From)
                        };
                    }),
                )
                .child(
                    compact_button("⇄", ButtonVariant::Icon, t)
                        .key("diff-swap")
                        .label("swap compare sides")
                        .on_press(|s: &mut AppState| {
                            std::mem::swap(&mut s.diff.from, &mut s.diff.to);
                            crate::background::start_diff_compute(s);
                        }),
                ),
        )
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .items_center()
                .gap(4.0)
                .child(
                    text("→")
                        .font(t.text_caption())
                        .color(t.text_secondary),
                )
                .child(
                    compact_button(
                        &format!("To · {}", side_label(&state.diff.to)),
                        if to_armed {
                            ButtonVariant::Primary
                        } else {
                            ButtonVariant::Secondary
                        },
                        t,
                    )
                    .key("diff-side-to")
                    .label("choose compare To side")
                    .min_w(0.0)
                    .grow(1.0)
                    .on_press(|s: &mut AppState| {
                        s.diff.marker = if s.diff.marker == Some(DiffTarget::To) {
                            None
                        } else {
                            Some(DiffTarget::To)
                        };
                    }),
                ),
        )
}

fn history(state: &AppState, t: &Theme) -> El {
    let mut list = col()
        .key("diff-history")
        .w_full()
        .h(220.0)
        .min_h(0.0)
        .min_w(0.0)
        .gap(0.0);

    let working_selected = matches!(state.diff.from, DiffSide::WorkingTree)
        || matches!(state.diff.to, DiffSide::WorkingTree);
    // Clicking the working-tree row previews the working tree against HEAD (the
    // change it sits on top of), never against HEAD's parent.
    let head = state
        .diff
        .history
        .iter()
        .find(|entry| entry.working_copy)
        .map(|entry| entry.revision.clone());

    let graph = crate::revisions::history_graph(&state.diff.history);
    let lane_count = graph.lane_count.max(1);
    let mut body = col()
        .key("vcs-graph")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .min_w(0.0)
        .gap(0.0);

    // The pinned working-tree row is always usable, even without a VCS. Under
    // jj the working copy is the active change itself and already has a row
    // (`@`), so there is no separate working-tree row to add. The legacy
    // Compare key wraps the shared graph row as its press target.
    if state.diff.backend != deccy::vcs::Backend::Jj {
        let shared = vcs_graph::worktree_row(
            "vcs-worktree-row",
            "vcs-gutter-worktree",
            working_selected,
            lane_count,
            t,
        )
        .on_press(move |s: &mut AppState| {
            choose_history(s, DiffSide::WorkingTree, head.clone());
        });
        // The shared row is the single focusable button; the legacy key
        // remains a plain press-target wrapper around it.
        body = body.child(
            el().key("diff-history-working-tree")
                .w_full()
                .min_w(0.0)
                .child(shared),
        );
    }

    let note = if state.diff.backend == deccy::vcs::Backend::None {
        Some(("no revisions", t.base.text_secondary))
    } else if let Some(error) = &state.diff.history_error {
        Some((error.as_str(), t.danger))
    } else if state.diff.history_loading && state.diff.history.is_empty() {
        Some(("listing revisions…", t.base.text_secondary))
    } else if state.diff.history.is_empty() {
        Some(("no revisions", t.base.text_secondary))
    } else {
        None
    };
    if let Some((message, color)) = note {
        return list.child(body.child(
            text(message)
                .key("diff-history-note")
                .font(type_::MONO_CAPTION)
                .color(color)
                .padding(6.0),
        ));
    }

    let count = state.diff.history.len();
    let theme_for_rows = t.clone();
    let graph_for_rows = graph;
    let rows = col()
        .key("vcs-rows")
        .w_full()
        .min_h(0.0)
        .min_w(0.0)
        .gap(0.0)
        .growth(rune::GrowthSpec::default())
        .virtual_overscan(0.0, 0.0)
        .virtual_rows(
            count,
            ROW_H,
            |s: &AppState, index| {
                s.diff
                    .history
                    .get(index)
                    .map(|entry| {
                        let row_short = vcs_graph::short8(
                            entry.change_id.as_deref().unwrap_or(&entry.revision),
                        );
                        Cow::Owned(format!("diff-history-row-{row_short}"))
                    })
                    .unwrap_or_else(|| Cow::Borrowed("diff-history-row-"))
            },
            move |s: &AppState, index| {
                let Some(entry) = s.diff.history.get(index) else {
                    return el().key(format!("vcs-row-{index}")).h(ROW_H);
                };
                let row_short = vcs_graph::short8(
                    entry.change_id.as_deref().unwrap_or(&entry.revision),
                );
                let row_key = vcs_graph::revision_row_key(&entry.revision);
                let gutter_key = vcs_graph::revision_gutter_key(&entry.revision);
                let selected = matches!(&s.diff.from, DiffSide::Revision(r) if *r == entry.revision)
                    || matches!(&s.diff.to, DiffSide::Revision(r) if *r == entry.revision);
                let subject = if entry.description.is_empty() {
                    "(no description)".to_string()
                } else {
                    entry.description.clone()
                };
                let label = format!("{row_short} {subject}");
                let fill = if selected {
                    theme_for_rows.accent_selected
                } else {
                    Color::TRANSPARENT
                };
                let side = DiffSide::Revision(entry.revision.clone());
                let parent = entry.parents.first().cloned();
                let shared = vcs_graph::revision_row(
                    &row_key,
                    &gutter_key,
                    label,
                    graph_for_rows.rows.get(index),
                    lane_count,
                    fill,
                    theme_for_rows.base.text,
                    &theme_for_rows,
                )
                .on_press(move |s: &mut AppState| {
                    choose_history(s, side.clone(), parent.clone());
                });
                // The shared revision row is the single focusable button;
                // the legacy key stays as its press-target wrapper.
                el().key(format!("diff-history-row-{row_short}"))
                    .w_full()
                    .min_w(0.0)
                    .child(shared)
            },
        );

    let scroll = col()
        .key("vcs-scroll")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .min_w(0.0)
        .scroll(ScrollSpec::default())
        .child(rows);
    body = body.child(scroll);
    list = list.child(body);
    list
}

/// A history click: relocate the armed marker, or preview that change.
fn choose_history(state: &mut AppState, side: DiffSide, parent: Option<String>) {
    state.diff.resolve_default = false;
    state.diff.default_generation += 1;
    match state.diff.marker.take() {
        Some(DiffTarget::From) => state.diff.from = side,
        Some(DiffTarget::To) => state.diff.to = side,
        None => {
            state.diff.to = side;
            state.diff.from = match parent {
                Some(parent) => DiffSide::Revision(parent),
                None => DiffSide::WorkingTree,
            };
        }
    }
    crate::background::start_diff_compute(state);
}

fn changelist(state: &AppState, t: &Theme) -> El {
    let mut list = col()
        .key("diff-changelist")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .gap(2.0)
        .scroll(ScrollSpec::default());

    if let Some(error) = &state.diff.error {
        return list.child(
            text(error.clone())
                .key("diff-changelist-note")
                .font(type_::MONO_CAPTION)
                .color(t.danger)
                .padding(6.0),
        );
    }
    if state.diff.loading && state.diff.result.is_none() {
        return list.child(
            text("computing diff…")
                .key("diff-changelist-note")
                .font(type_::MONO_CAPTION)
                .color(t.base.text_secondary)
                .padding(6.0),
        );
    }
    let Some(result) = &state.diff.result else {
        return list.child(
            text("no comparison yet")
                .key("diff-changelist-note")
                .font(type_::MONO_CAPTION)
                .color(t.base.text_secondary)
                .padding(6.0),
        );
    };
    let added = result.graph.added.len();
    let removed = result.graph.removed.len();
    let changed = result.graph.changed.len();
    list = list.child(
        row()
            .key("diff-counts")
            .w_full()
            .items_center()
            .gap(8.0)
            .child(
                text(format!("+{added} added"))
                    .font(type_::MONO_CAPTION)
                    .color(t.ok),
            )
            .child(
                text(format!("−{removed} removed"))
                    .font(type_::MONO_CAPTION)
                    .color(t.danger),
            )
            .child(
                text(format!("~{changed} changed"))
                    .font(type_::MONO_CAPTION)
                    .color(t.warn),
            ),
    );

    // Impact rows: one per derived category with a delta, in deccy's order.
    for impact in impact_rows(state, result, t) {
        list = list.child(impact);
    }

    // The added/removed/changed sections, each with one row per node.
    for section in node_sections(state, result, t) {
        list = list.child(section);
    }

    list = list.child(divider(t).key("diff-changelist-divider"));
    list = list.child(changes(state, result, t));
    list
}

/// One impact row per category with a delta: `<label> +<introduced> −<resolved>`.
/// The row is pressable when every delta in the category names the same node
/// and that node is part of the displayed graph.
fn impact_rows(state: &AppState, result: &crate::diff_engine::DiffResult, t: &Theme) -> Vec<El> {
    use deccy::diff::Delta;

    let impact = &result.graph.impact;
    let mut rows = Vec::new();
    let mut add = |label: &'static str, ids: Vec<String>, introduced: usize, resolved: usize| {
        if introduced == 0 && resolved == 0 {
            return;
        }
        let unique: std::collections::BTreeSet<&String> = ids.iter().collect();
        let selectable = if unique.len() == 1 {
            let id = unique.iter().next().map(|id| (*id).clone());
            id.filter(|id| super::selectable_order(state).contains(id))
        } else {
            None
        };
        let mut row = row()
            .key(format!("diff-impact-{label}"))
            .w_full()
            .min_h(22.0)
            .px(6.0)
            .gap(6.0)
            .items_center()
            .radius(4.0)
            .child(
                text(format!("{label} +{introduced} −{resolved}"))
                    .font(type_::MONO_CAPTION)
                    .color(t.warn),
            );
        if let Some(id) = selectable {
            row = row.on_press(move |s: &mut AppState| select_marked(s, &id));
        }
        rows.push(row);
    };

    let nodes = |deltas: &mut dyn Iterator<Item = (&str, Delta)>| {
        let mut ids = Vec::new();
        let mut introduced = 0;
        let mut resolved = 0;
        for (id, delta) in deltas {
            ids.push(id.to_string());
            match delta {
                Delta::Introduced => introduced += 1,
                Delta::Resolved => resolved += 1,
            }
        }
        (ids, introduced, resolved)
    };

    let (ids, i, r) = nodes(
        &mut impact
            .stale
            .iter()
            .map(|delta| (delta.connector.as_str(), delta.change)),
    );
    add("stale", ids, i, r);
    let (ids, i, r) = nodes(
        &mut impact
            .dangling
            .iter()
            .map(|delta| (delta.connector.as_str(), delta.change)),
    );
    add("dangling", ids, i, r);
    let (ids, i, r) = nodes(&mut impact.collisions.iter().map(|delta| {
        (
            delta.owners.first().map(String::as_str).unwrap_or(""),
            delta.change,
        )
    }));
    add("collisions", ids, i, r);
    let (ids, i, r) = nodes(&mut impact.cycles.iter().map(|delta| {
        (
            delta.ids.first().map(String::as_str).unwrap_or(""),
            delta.change,
        )
    }));
    add("cycles", ids, i, r);
    let (ids, i, r) = nodes(
        &mut impact
            .orphans
            .iter()
            .map(|delta| (delta.id.as_str(), delta.change)),
    );
    add("orphans", ids, i, r);
    rows
}

/// The `added N` / `removed N` / `changed N` node sections.
fn node_sections(state: &AppState, result: &crate::diff_engine::DiffResult, t: &Theme) -> Vec<El> {
    let mut sections = Vec::new();
    let model = state.active_model();
    let working = state.model.as_ref();
    for (mark, count) in [
        (Mark::Added, result.graph.added.len()),
        (Mark::Removed, result.graph.removed.len()),
        (Mark::Changed, result.graph.changed.len()),
    ] {
        if count == 0 {
            continue;
        }
        let slug = mark_slug(mark);
        let mut section = col()
            .key(format!("diff-section-{slug}"))
            .w_full()
            .gap(1.0)
            .child(section_heading(slug, t));
        let ids: Vec<String> = match mark {
            Mark::Added => result.graph.added.iter().map(|s| s.id.clone()).collect(),
            Mark::Removed => result.graph.removed.iter().map(|s| s.id.clone()).collect(),
            Mark::Changed => result.graph.changed.iter().map(|s| s.id.clone()).collect(),
        };
        for id in ids {
            let node = model.and_then(|model| model.nodes.get(&id));
            let title = node
                .map(|node| {
                    if node.title.is_empty() {
                        "(untitled)".to_string()
                    } else {
                        node.title.clone()
                    }
                })
                .unwrap_or_else(|| "(not in the displayed graph)".to_string());
            let kind_type = node
                .map(|node| {
                    format!(
                        "{} · {}",
                        match node.kind {
                            deccy::record::Kind::Decision => "decision",
                            deccy::record::Kind::Connector => "connector",
                        },
                        node.kind_type
                    )
                })
                .or_else(|| match mark {
                    Mark::Added => result
                        .graph
                        .added
                        .iter()
                        .find(|s| s.id == id)
                        .map(|s| format!("{} · {}", kind_label(s.kind), s.kind_type)),
                    Mark::Removed => result
                        .graph
                        .removed
                        .iter()
                        .find(|s| s.id == id)
                        .map(|s| format!("{} · {}", kind_label(s.kind), s.kind_type)),
                    Mark::Changed => None,
                })
                .unwrap_or_default();
            let detail = match mark {
                Mark::Changed => result
                    .graph
                    .changed
                    .iter()
                    .find(|change| change.id == id)
                    .map(change_summary)
                    .unwrap_or_default(),
                _ => String::new(),
            };
            let absent = working.is_none_or(|model| !model.nodes.contains_key(&id));
            let row_id = id.clone();
            let mut row = row()
                .key(format!("diff-mark-{slug}-{id}"))
                .w_full()
                .min_w(0.0)
                .min_h(24.0)
                .px(6.0)
                .gap(6.0)
                .items_center()
                .radius(t.radius_sm)
                .fill(Color::TRANSPARENT)
                .hover_fill(t.hover)
                .press_fill(t.pressed)
                .focusable(true)
                .focus_ring(2.0, -2.0, t.accent)
                .cursor(rune::Cursor::Pointer)
                .role("button")
                .label(format!("select {slug} node {id}"))
                .on_press(move |s: &mut AppState| select_marked(s, &row_id))
                .child(
                    text(mark_glyph(mark))
                        .font(type_::MONO_CAPTION)
                        .color(mark_color(mark, t)),
                )
                .child(
                    text(id.chars().take(8).collect::<String>())
                        .font(type_::MONO_CAPTION)
                        .color(mark_color(mark, t)),
                )
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .child(
                            text(title)
                                .font(type_::BODY)
                                .color(if mark == Mark::Removed {
                                    t.danger
                                } else {
                                    t.base.text
                                })
                                .truncate()
                                .min_w(0.0),
                        )
                        .child(
                            text(if detail.is_empty() {
                                kind_type
                            } else {
                                format!("{kind_type} · {detail}")
                            })
                            .font(type_::MONO_CAPTION)
                            .color(t.base.text_secondary)
                            .truncate()
                            .min_w(0.0),
                        ),
                );
            if absent {
                row = row.child(
                    text("not in the working tree")
                        .font(type_::MONO_CAPTION)
                        .color(t.base.text_secondary),
                );
            }
            section = section.child(row);
        }
        sections.push(section);
    }
    sections
}

fn kind_label(kind: deccy::record::Kind) -> &'static str {
    match kind {
        deccy::record::Kind::Decision => "decision",
        deccy::record::Kind::Connector => "connector",
    }
}

/// One-line summary of a changed node's facts, in record order.
fn change_summary(change: &deccy::diff::NodeChange) -> String {
    let mut parts = Vec::new();
    for field in &change.fields {
        parts.push(match field {
            deccy::diff::FieldChange::Kind { from, to } => {
                format!("kind {} → {}", kind_label(*from), kind_label(*to))
            }
            deccy::diff::FieldChange::Type { from, to } => format!("type \"{from}\" → \"{to}\""),
            deccy::diff::FieldChange::Title { from, to } => {
                format!("title \"{from}\" → \"{to}\"")
            }
            deccy::diff::FieldChange::Rationale { from, to } => format!(
                "rationale {} → {}",
                from.as_deref().unwrap_or("null"),
                to.as_deref().unwrap_or("null")
            ),
        });
    }
    if let Some(prose) = &change.prose {
        parts.push(format!(
            "rationale {} → {} bytes",
            prose.from_bytes, prose.to_bytes
        ));
    }
    let mut claims = [0usize; 3];
    for claim in &change.claims {
        match claim {
            deccy::diff::ClaimChange::Added { .. } => claims[0] += 1,
            deccy::diff::ClaimChange::Rehashed { .. } => claims[1] += 1,
            deccy::diff::ClaimChange::Removed { .. } => claims[2] += 1,
        }
    }
    if claims.iter().any(|count| *count > 0) {
        parts.push(format!(
            "claims +{} ~{} −{}",
            claims[0], claims[1], claims[2]
        ));
    }
    let mut pins = [0usize; 3];
    for pin in &change.pins {
        match pin {
            deccy::diff::PinChange::Added { .. } => pins[0] += 1,
            deccy::diff::PinChange::Repinned { .. } => pins[1] += 1,
            deccy::diff::PinChange::Removed { .. } => pins[2] += 1,
        }
    }
    if pins.iter().any(|count| *count > 0) {
        parts.push(format!("pins +{} ~{} −{}", pins[0], pins[1], pins[2]));
    }
    parts.join(" · ")
}

fn select_marked(state: &mut AppState, id: &str) {
    // A row whose node is not in the displayed graph is inert.
    let order = super::selectable_order(state);
    if !order.iter().any(|candidate| candidate == id) {
        return;
    }
    state.diff.selected = Some(id.to_string());
    state.selection.select_only(id, &order);
    state.graph.focused = Some(id.to_string());
    state.refresh_rationale_cache();
}

/// The pinned `Changes · <id8>` section for the selected node.
fn changes(state: &AppState, result: &crate::diff_engine::DiffResult, t: &Theme) -> El {
    let Some(id) = state
        .diff
        .selected
        .clone()
        .or_else(|| state.selection.primary().map(str::to_string))
    else {
        // The inspector already owns the empty-selection message; the
        // changelist stays quiet instead of repeating it.
        return el().key("diff-changes").h(0.0);
    };
    let mut section = col()
        .key("diff-changes")
        .w_full()
        .min_w(0.0)
        .gap(2.0)
        .child(section_heading(
            &format!("Changes · {}", id.chars().take(8).collect::<String>()),
            t,
        ));

    if let Some(change) = result.graph.changed.iter().find(|change| change.id == id) {
        section = section.child(
            text(format!(
                "digest {} → {}",
                change.from.chars().take(8).collect::<String>(),
                change.to.chars().take(8).collect::<String>()
            ))
            .key(format!("diff-digest-{id}"))
            .font(type_::MONO_CAPTION)
            .color(t.base.text_secondary),
        );
        for field in &change.fields {
            match field {
                deccy::diff::FieldChange::Rationale { from, to } => {
                    let label = format!(
                        "rationale {} → {}",
                        from.as_deref().unwrap_or("null"),
                        to.as_deref().unwrap_or("null")
                    );
                    let node = id.clone();
                    section = section.child(
                        fact_row(&format!("diff-fact-rationale-{id}"), &label, t).on_press(
                            move |s: &mut AppState| {
                                let pointer = rationale_pointer(s, &node);
                                crate::background::start_diff_text(s, &node, &pointer, "rationale");
                            },
                        ),
                    );
                }
                other => {
                    let label = match other {
                        deccy::diff::FieldChange::Kind { from, to } => {
                            format!("kind {} → {}", kind_label(*from), kind_label(*to))
                        }
                        deccy::diff::FieldChange::Type { from, to } => {
                            format!("type \"{from}\" → \"{to}\"")
                        }
                        deccy::diff::FieldChange::Title { from, to } => {
                            format!("title \"{from}\" → \"{to}\"")
                        }
                        deccy::diff::FieldChange::Rationale { .. } => unreachable!(),
                    };
                    section = section.child(
                        text(label)
                            .key(format!("diff-field-{}-{}", id, other.name()))
                            .font(type_::MONO_CAPTION)
                            .color(t.base.text_secondary),
                    );
                }
            }
        }
        if let Some(prose) = &change.prose {
            let node = id.clone();
            section = section.child(
                fact_row(
                    &format!("diff-fact-rationale-{id}"),
                    &format!("rationale {} → {} bytes", prose.from_bytes, prose.to_bytes),
                    t,
                )
                .on_press(move |s: &mut AppState| {
                    let pointer = rationale_pointer(s, &node);
                    crate::background::start_diff_text(s, &node, &pointer, "rationale");
                }),
            );
        }
        for (index, claim) in change.claims.iter().enumerate() {
            let (glyph, path, detail) = match claim {
                deccy::diff::ClaimChange::Added { path, hash } => ("+", path, hash.clone()),
                deccy::diff::ClaimChange::Removed { path, hash } => ("−", path, hash.clone()),
                deccy::diff::ClaimChange::Rehashed { path, from, to } => {
                    ("~", path, format!("{from} → {to}"))
                }
            };
            let claim_path = path.clone();
            let node = id.clone();
            section = section.child(
                fact_row(
                    &format!("diff-fact-claim-{id}-{index}"),
                    &format!("claim {glyph} {path} {detail}"),
                    t,
                )
                .on_press(move |s: &mut AppState| {
                    crate::background::start_diff_text(s, &node, &claim_path, &claim_path);
                }),
            );
        }
        for (index, pin) in change.pins.iter().enumerate() {
            let (glyph, end, target, detail) = match pin {
                deccy::diff::PinChange::Added { end, id, at } => ("+", *end, id, at.clone()),
                deccy::diff::PinChange::Removed { end, id, at } => ("−", *end, id, at.clone()),
                deccy::diff::PinChange::Repinned { end, id, from, to } => {
                    ("~", *end, id, format!("{from} → {to}"))
                }
            };
            section = section.child(
                text(format!(
                    "pin {glyph} {} {} {detail}",
                    end.as_str(),
                    target.chars().take(8).collect::<String>()
                ))
                .key(format!("diff-pin-{id}-{index}"))
                .font(type_::MONO_CAPTION)
                .color(t.base.text_secondary),
            );
        }
    } else if let Some(summary) = result.graph.added.iter().find(|summary| summary.id == id) {
        section = section.child(
            text(format!(
                "added {} · {}",
                kind_label(summary.kind),
                summary.kind_type
            ))
            .key(format!("diff-summary-{id}"))
            .font(type_::MONO_CAPTION)
            .color(t.ok),
        );
        section = section.child(rationale_row(result, &id, t));
        for row in claim_fact_rows(&result.to_snapshot, &id, "+", t) {
            section = section.child(row);
        }
    } else if let Some(summary) = result.graph.removed.iter().find(|summary| summary.id == id) {
        section = section.child(
            text(format!(
                "removed {} · {}",
                kind_label(summary.kind),
                summary.kind_type
            ))
            .key(format!("diff-summary-{id}"))
            .font(type_::MONO_CAPTION)
            .color(t.danger),
        );
        section = section.child(rationale_row(result, &id, t));
        for row in claim_fact_rows(&result.from_snapshot, &id, "−", t) {
            section = section.child(row);
        }
    } else {
        section = section.child(
            text("no recorded change")
                .key(format!("diff-summary-{id}"))
                .font(type_::MONO_CAPTION)
                .color(t.base.text_secondary),
        );
    }
    section
}

/// One clickable claim row per claim recorded on `snapshot`'s node.
fn claim_fact_rows(snapshot: &deccy::diff::Snapshot, id: &str, glyph: &str, t: &Theme) -> Vec<El> {
    let Some(entry) = snapshot.node(id) else {
        return Vec::new();
    };
    entry
        .node
        .record
        .claims
        .iter()
        .enumerate()
        .map(|(index, (path, hash))| {
            let claim_path = path.clone();
            let node = id.to_string();
            fact_row(
                &format!("diff-fact-claim-{id}-{index}"),
                &format!("claim {glyph} {path} {hash}"),
                t,
            )
            .on_press(move |s: &mut AppState| {
                crate::background::start_diff_text(s, &node, &claim_path, &claim_path);
            })
        })
        .collect()
}

fn rationale_row(result: &crate::diff_engine::DiffResult, id: &str, t: &Theme) -> El {
    let has_pointer = [&result.from_snapshot, &result.to_snapshot]
        .iter()
        .any(|snapshot| {
            snapshot
                .node(id)
                .is_some_and(|entry| entry.node.record.rationale.is_some())
        });
    if !has_pointer {
        return el().key(format!("diff-rationale-absent-{id}")).h(0.0);
    }
    let node = id.to_string();
    fact_row(&format!("diff-fact-rationale-{id}"), "rationale", t).on_press(
        move |s: &mut AppState| {
            let pointer = rationale_pointer(s, &node);
            crate::background::start_diff_text(s, &node, &pointer, "rationale");
        },
    )
}

fn rationale_pointer(state: &AppState, id: &str) -> String {
    state
        .active_result()
        .and_then(|result| {
            result
                .from_snapshot
                .node(id)
                .and_then(|entry| entry.node.record.rationale.clone())
                .or_else(|| {
                    result
                        .to_snapshot
                        .node(id)
                        .and_then(|entry| entry.node.record.rationale.clone())
                })
        })
        .unwrap_or_else(|| format!("rationale/{id}.md"))
}

fn fact_row(key: &str, label: &str, t: &Theme) -> El {
    row()
        .key(key.to_string())
        .w_full()
        .min_w(0.0)
        .min_h(22.0)
        .px(4.0)
        .gap(4.0)
        .items_center()
        .radius(t.radius_sm)
        .fill(Color::TRANSPARENT)
        .hover_fill(t.hover)
        .press_fill(t.pressed)
        .focusable(true)
        .focus_ring(2.0, -2.0, t.accent)
        .cursor(rune::Cursor::Pointer)
        .role("button")
        .label(label.to_string())
        .child(
            text(label.to_string())
                .font(type_::MONO_CAPTION)
                .color(t.accent)
                .truncate()
                .min_w(0.0)
                .grow(1.0),
        )
}

// ---------------------------------------------------------------------------
// Centre text-diff viewer
// ---------------------------------------------------------------------------

/// The centre pane while a fact text diff is open, or `None`.
pub fn text_viewer(state: &AppState, t: &Theme) -> Option<El> {
    let view = state.active_text()?;
    let mut body = col().w_full().grow(1.0).min_h(0.0).gap(1.0);
    // Wrapping constrains rows to the pane width (vertical scroll only);
    // without it long lines keep their natural width and scroll sideways too.
    body = if view.wrap {
        body.scroll(ScrollSpec::default())
    } else {
        body.scroll_xy()
    };
    match &view.status {
        TextDiffStatus::Loading => {
            body = body.child(
                text("loading diff…")
                    .font(type_::MONO_CAPTION)
                    .color(t.base.text_secondary)
                    .padding(8.0),
            );
        }
        TextDiffStatus::Error(error) => {
            body = body.child(
                text(error.clone())
                    .font(type_::MONO_CAPTION)
                    .color(t.danger)
                    .padding(8.0),
            );
        }
        TextDiffStatus::Binary {
            from_bytes,
            to_bytes,
        } => {
            body = body.child(
                text(format!(
                    "binary content differs ({from_bytes} → {to_bytes} bytes)"
                ))
                .font(type_::MONO_CAPTION)
                .color(t.base.text_secondary)
                .padding(8.0),
            );
        }
        TextDiffStatus::TooLarge {
            from_bytes,
            to_bytes,
        } => {
            body = body.child(
                text(format!(
                    "too large to diff ({from_bytes} → {to_bytes} bytes); the text-diff ceiling is {MAX_TEXT_BYTES} bytes"
                ))
                .font(type_::MONO_CAPTION)
                .color(t.warn)
                .padding(8.0),
            );
        }
        TextDiffStatus::Lines(lines) => {
            for line in lines {
                let (marker, color) = match line.kind {
                    LineKind::Added => ("+", t.ok),
                    LineKind::Removed => ("−", t.danger),
                    LineKind::Context => (" ", t.base.text_secondary),
                    LineKind::Hunk => ("@@", t.accent),
                };
                let gutter = match (line.old_no, line.new_no) {
                    (Some(old), Some(new)) => format!("{old:>5} {new:>5}"),
                    (Some(old), None) => format!("{old:>5} {:>5}", ""),
                    (None, Some(new)) => format!("{:>5} {new:>5}", ""),
                    (None, None) => "          ".to_string(),
                };
                let mut content = text(line.text.clone()).font(type_::MONO_CAPTION).color(
                    if line.kind == LineKind::Context {
                        t.base.text
                    } else {
                        color
                    },
                );
                if view.wrap {
                    content = content.wrap().min_w(0.0).grow(1.0);
                }
                let mut line_row = row().w_full().gap(6.0);
                line_row = if view.wrap {
                    line_row.items_start()
                } else {
                    line_row.items_center()
                };
                body = body.child(
                    line_row
                        .child(
                            text(gutter)
                                .font(type_::MONO_CAPTION)
                                .color(t.base.text_secondary),
                        )
                        .child(text(marker).font(type_::MONO_CAPTION).color(color))
                        .child(content),
                );
            }
        }
    }

    let wrap = if view.wrap { "wrap on" } else { "wrap off" };
    Some(
        col()
            .key("diff-text-pane")
            .w_full()
            .h_full()
            .min_h(0.0)
            .fill(t.canvas)
            .on_press(|_: &mut AppState, _: &mut rune::Tx| {})
            .child(
                // Two compact header rows keep the title and the From → To
                // sides readable even when the viewer is only ~155px wide.
                col()
                    .key("diff-text-header")
                    .w_full()
                    .min_w(0.0)
                    .px(8.0)
                    .py(4.0)
                    .gap(2.0)
                    .fill(t.surface)
                    .child(
                        row()
                            .w_full()
                            .min_w(0.0)
                            .items_center()
                            .gap(6.0)
                            .child(
                                text(view.title.clone())
                                    .font(t.text_title())
                                    .color(t.text)
                                    .truncate()
                                    .min_w(0.0)
                                    .grow(1.0),
                            )
                            .child(
                                button("✕", ButtonVariant::Icon, t)
                                    .key("diff-text-close")
                                    .label("close text diff")
                                    .on_press(|s: &mut AppState| s.close_active_text()),
                            ),
                    )
                    .child(
                        row()
                            .w_full()
                            .min_w(0.0)
                            .items_center()
                            .gap(6.0)
                            .child(
                                text(format!(
                                    "{} → {}",
                                    side_label(&view.from),
                                    side_label(&view.to)
                                ))
                                .font(type_::MONO_CAPTION)
                                .color(t.base.text_secondary)
                                .truncate()
                                .min_w(0.0)
                                .grow(1.0),
                            )
                            .child(
                                compact_button(wrap, ButtonVariant::Ghost, t)
                                    .key("diff-text-wrap")
                                    .label("toggle diff text wrap")
                                    .on_press(|s: &mut AppState| {
                                        if s.diff.open {
                                            if let Some(view) = s.diff.text.as_mut() {
                                                view.wrap = !view.wrap;
                                            }
                                        } else if let Some(text_view) = s.history_text.as_mut() {
                                            text_view.wrap = !text_view.wrap;
                                        }
                                    }),
                            ),
                    ),
            )
            .child(el().w_full().h(1.0).fill(t.border))
            .child(body),
    )
}
