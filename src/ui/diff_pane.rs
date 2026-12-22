//! Diff mode: the left pane (history + changelist) and the centre text-diff
//! viewer.
//!
//! Both are pure projections of [`AppState`]: the pane never reads a file or
//! runs a VCS command itself, it only renders what the background jobs in
//! `crate::background` landed. Marks, sides and the opened fact come from the
//! answered [`crate::diff_engine::DiffResult`].

use rune::tok::type_;
use rune::{col, el, row, text, El, ScrollSpec};

use crate::app_state::{AppState, DiffTarget, TextDiffStatus};
use crate::diff_engine::{DiffSide, LineKind, Mark, MAX_TEXT_BYTES};

use super::theme::Theme;
use super::widgets::{badge, divider, heading, toolbar_button};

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

fn short(revision: &str) -> String {
    revision.chars().take(8).collect()
}

/// The left rail in diff mode.
pub fn diff_pane(state: &AppState, t: &Theme) -> El {
    let pane = col()
        .key("diff-mode")
        .w_full()
        .h_full()
        .min_h(0.0)
        .gap(6.0)
        .padding(8.0)
        .fill(t.base.card)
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
        .child(heading("history", t).key("diff-history-heading"))
        .child(history(state, t))
        .child(divider(t).key("diff-divider"))
        .child(changelist(state, t));
    pane
}

fn header(_state: &AppState, t: &Theme) -> El {
    row()
        .key("diff-header")
        .w_full()
        .items_center()
        .gap(6.0)
        .child(heading("diff", t).grow(1.0))
        .child(
            toolbar_button("↻", t)
                .key("diff-refresh")
                .on_press(|s: &mut AppState| {
                    s.diff.history_generation += 1;
                    s.diff.history_loading = true;
                    crate::background::start_diff_history(s);
                    crate::background::start_diff_compute(s);
                }),
        )
        .child(
            toolbar_button("✕", t)
                .key("diff-close")
                .on_press(|s: &mut AppState| s.close_diff()),
        )
}

fn side_toggles(state: &AppState, t: &Theme) -> El {
    let from_armed = state.diff.marker == Some(DiffTarget::From);
    let to_armed = state.diff.marker == Some(DiffTarget::To);
    row()
        .key("diff-sides")
        .w_full()
        .items_center()
        .gap(4.0)
        .child(
            el().key("diff-side-from")
                .h(24.0)
                .px(8.0)
                .radius(5.0)
                .center()
                .fill(if from_armed { t.raised } else { t.base.bg })
                .border(1.0, if from_armed { t.accent } else { t.border })
                .on_press(|s: &mut AppState| {
                    s.diff.marker = if s.diff.marker == Some(DiffTarget::From) {
                        None
                    } else {
                        Some(DiffTarget::From)
                    };
                })
                .child(
                    text(format!("From · {}", side_label(&state.diff.from)))
                        .font(type_::MONO_CAPTION)
                        .color(t.base.text),
                ),
        )
        .child(
            text("→")
                .font(type_::MONO_CAPTION)
                .color(t.base.text_secondary),
        )
        .child(
            el().key("diff-side-to")
                .h(24.0)
                .px(8.0)
                .radius(5.0)
                .center()
                .fill(if to_armed { t.raised } else { t.base.bg })
                .border(1.0, if to_armed { t.accent } else { t.border })
                .on_press(|s: &mut AppState| {
                    s.diff.marker = if s.diff.marker == Some(DiffTarget::To) {
                        None
                    } else {
                        Some(DiffTarget::To)
                    };
                })
                .child(
                    text(format!("To · {}", side_label(&state.diff.to)))
                        .font(type_::MONO_CAPTION)
                        .color(t.base.text),
                ),
        )
}

fn history(state: &AppState, t: &Theme) -> El {
    let mut list = col()
        .key("diff-history")
        .w_full()
        .h(220.0)
        .gap(1.0)
        .scroll(ScrollSpec::default());

    // The pinned working-tree row is always usable, even without a VCS.
    let working_selected = matches!(state.diff.from, DiffSide::WorkingTree)
        || matches!(state.diff.to, DiffSide::WorkingTree);
    let head_parent = state
        .diff
        .history
        .iter()
        .find(|entry| entry.working_copy)
        .map(|entry| {
            entry
                .parents
                .first()
                .cloned()
                .unwrap_or_else(|| entry.revision.clone())
        });
    list = list.child(
        history_row(
            "diff-history-working-tree",
            "working tree",
            None,
            working_selected,
            t,
        )
        .on_press(move |s: &mut AppState| {
            choose_history(s, DiffSide::WorkingTree, head_parent.clone());
        }),
    );

    if state.diff.backend == deccy::vcs::Backend::None {
        list = list.child(
            text("no revisions")
                .key("diff-history-note")
                .font(type_::MONO_CAPTION)
                .color(t.base.text_secondary)
                .padding(6.0),
        );
        return list;
    }
    if let Some(error) = &state.diff.history_error {
        list = list.child(
            text(error.clone())
                .key("diff-history-note")
                .font(type_::MONO_CAPTION)
                .color(t.danger)
                .padding(6.0),
        );
        return list;
    }
    if state.diff.history_loading && state.diff.history.is_empty() {
        list = list.child(
            text("listing revisions…")
                .key("diff-history-note")
                .font(type_::MONO_CAPTION)
                .color(t.base.text_secondary)
                .padding(6.0),
        );
        return list;
    }
    if state.diff.history.is_empty() {
        list = list.child(
            text("no revisions")
                .key("diff-history-note")
                .font(type_::MONO_CAPTION)
                .color(t.base.text_secondary)
                .padding(6.0),
        );
        return list;
    }
    for entry in &state.diff.history {
        let revision = entry.revision.clone();
        let row_short = short(&entry.revision);
        let selected = matches!(&state.diff.from, DiffSide::Revision(r) if *r == revision)
            || matches!(&state.diff.to, DiffSide::Revision(r) if *r == revision);
        let subject = if entry.description.is_empty() {
            "(no description)".to_string()
        } else {
            entry.description.clone()
        };
        let parent = entry.parents.first().cloned();
        let side = DiffSide::Revision(revision.clone());
        list = list.child(
            history_row(
                &format!("diff-history-row-{row_short}"),
                &row_short,
                Some(&subject),
                selected,
                t,
            )
            .on_press(move |s: &mut AppState| {
                choose_history(s, side.clone(), parent.clone());
            }),
        );
    }
    list
}

fn history_row(key: &str, label: &str, subject: Option<&str>, selected: bool, t: &Theme) -> El {
    let mut content = row()
        .w_full()
        .min_h(24.0)
        .px(6.0)
        .gap(6.0)
        .items_center()
        .radius(4.0)
        .fill(if selected { t.selection } else { t.base.bg })
        .child(
            text(label.to_string())
                .font(type_::MONO_CAPTION)
                .color(if selected {
                    t.accent
                } else {
                    t.base.text_secondary
                }),
        );
    if let Some(subject) = subject {
        content = content.child(
            text(subject.to_string())
                .font(type_::MONO_CAPTION)
                .color(t.base.text)
                .truncate()
                .grow(1.0),
        );
    }
    content.key(key.to_string())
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
            .gap(4.0)
            .child(badge(&format!("+{added} added"), t.ok, t))
            .child(badge(&format!("−{removed} removed"), t.danger, t))
            .child(badge(&format!("~{changed} changed"), t.warn, t)),
    );

    let model = state.active_model();
    for (id, mark) in &result.marks {
        let title = model
            .and_then(|model| model.nodes.get(id))
            .map(|node| {
                if node.title.is_empty() {
                    "(untitled)".to_string()
                } else {
                    node.title.clone()
                }
            })
            .unwrap_or_else(|| "(not in the displayed graph)".to_string());
        let row_id = id.clone();
        list = list.child(
            row()
                .key(format!("diff-mark-{}-{id}", mark_slug(*mark)))
                .w_full()
                .min_h(24.0)
                .px(6.0)
                .gap(6.0)
                .items_center()
                .radius(4.0)
                .on_press(move |s: &mut AppState| select_marked(s, &row_id))
                .child(
                    text(mark_glyph(*mark))
                        .font(type_::MONO_CAPTION)
                        .color(mark_color(*mark, t)),
                )
                .child(
                    text(id.chars().take(8).collect::<String>())
                        .font(type_::MONO_CAPTION)
                        .color(mark_color(*mark, t)),
                )
                .child(
                    text(title)
                        .font(type_::BODY)
                        .color(t.base.text)
                        .truncate()
                        .grow(1.0),
                ),
        );
    }

    list = list.child(divider(t).key("diff-changelist-divider"));
    list = list.child(changes(state, result, t));
    list
}

fn select_marked(state: &mut AppState, id: &str) {
    state.diff.selected = Some(id.to_string());
    let order = super::selectable_order(state);
    if order.iter().any(|candidate| candidate == id) {
        state.selection.select_only(id, &order);
        state.graph.focused = Some(id.to_string());
    }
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
        return col().key("diff-changes").child(
            text("select a node to see its changes")
                .key("diff-changes-note")
                .font(type_::MONO_CAPTION)
                .color(t.base.text_secondary)
                .padding(4.0),
        );
    };
    let mut section = col().key("diff-changes").w_full().gap(2.0).child(heading(
        &format!("Changes · {}", id.chars().take(8).collect::<String>()),
        t,
    ));

    if let Some(change) = result.graph.changed.iter().find(|change| change.id == id) {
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
                    section = section.child(
                        text(format!("{} changed", other.name()))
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
            let (glyph, path) = match claim {
                deccy::diff::ClaimChange::Added { path, .. } => ("+", path),
                deccy::diff::ClaimChange::Removed { path, .. } => ("−", path),
                deccy::diff::ClaimChange::Rehashed { path, .. } => ("~", path),
            };
            let claim_path = path.clone();
            let node = id.clone();
            section = section.child(
                fact_row(
                    &format!("diff-fact-claim-{id}-{index}"),
                    &format!("claim {glyph} {path}"),
                    t,
                )
                .on_press(move |s: &mut AppState| {
                    crate::background::start_diff_text(s, &node, &claim_path, &claim_path);
                }),
            );
        }
        for (index, pin) in change.pins.iter().enumerate() {
            section = section.child(
                text(format!("pin {pin:?}"))
                    .key(format!("diff-pin-{id}-{index}"))
                    .font(type_::MONO_CAPTION)
                    .color(t.base.text_secondary),
            );
        }
    } else if result.graph.added.iter().any(|summary| summary.id == id) {
        section = section.child(
            text(format!("added kind · {id}"))
                .key(format!("diff-summary-{id}"))
                .font(type_::MONO_CAPTION)
                .color(t.ok),
        );
        section = section.child(rationale_row(result, &id, t));
    } else if result.graph.removed.iter().any(|summary| summary.id == id) {
        section = section.child(
            text(format!("removed kind · {id}"))
                .key(format!("diff-summary-{id}"))
                .font(type_::MONO_CAPTION)
                .color(t.danger),
        );
        section = section.child(rationale_row(result, &id, t));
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
        .diff
        .result
        .as_ref()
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
        .min_h(22.0)
        .px(4.0)
        .gap(4.0)
        .items_center()
        .radius(4.0)
        .child(
            text(label.to_string())
                .font(type_::MONO_CAPTION)
                .color(t.accent)
                .truncate()
                .grow(1.0),
        )
}

// ---------------------------------------------------------------------------
// Centre text-diff viewer
// ---------------------------------------------------------------------------

/// The centre pane while a fact text diff is open, or `None`.
pub fn text_viewer(state: &AppState, t: &Theme) -> Option<El> {
    let view = state.diff.text.as_ref()?;
    let mut body = col()
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .gap(1.0)
        .scroll(ScrollSpec::default());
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
                body = body.child(
                    row()
                        .w_full()
                        .items_center()
                        .gap(6.0)
                        .child(
                            text(gutter)
                                .font(type_::MONO_CAPTION)
                                .color(t.base.text_secondary),
                        )
                        .child(text(marker).font(type_::MONO_CAPTION).color(color))
                        .child(text(line.text.clone()).font(type_::MONO_CAPTION).color(
                            if line.kind == LineKind::Context {
                                t.base.text
                            } else {
                                color
                            },
                        )),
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
                row()
                    .w_full()
                    .h(30.0)
                    .px(10.0)
                    .items_center()
                    .gap(8.0)
                    .fill(t.base.bg)
                    .child(
                        text(view.title.clone())
                            .font(type_::SECTION)
                            .color(t.base.text),
                    )
                    .child(
                        text(format!(
                            "{} → {}",
                            side_label(&view.from),
                            side_label(&view.to)
                        ))
                        .font(type_::MONO_CAPTION)
                        .color(t.base.text_secondary),
                    )
                    .child(el().grow(1.0))
                    .child(toolbar_button(wrap, t).key("diff-text-wrap").on_press(
                        |s: &mut AppState| {
                            if let Some(view) = s.diff.text.as_mut() {
                                view.wrap = !view.wrap;
                            }
                        },
                    ))
                    .child(
                        toolbar_button("✕", t)
                            .key("diff-text-close")
                            .on_press(|s: &mut AppState| s.close_diff_text()),
                    ),
            )
            .child(el().w_full().h(1.0).fill(t.border))
            .child(body),
    )
}
