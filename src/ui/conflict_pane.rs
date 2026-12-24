//! Conflict mode: the left pane (the VCS conflict list) and the centre
//! workspace (sides, raw working file, per-region merge and resolution
//! controls).
//!
//! Listing, loading and resolving all happen in the pure
//! [`crate::conflicts`] module (on a worker, through `crate::background`);
//! this module only renders the state and wires buttons to those jobs.

use rune::tok::type_;
use rune::{col, el, row, text, Color, El, ScrollSpec};

use crate::app_state::AppState;
use crate::conflicts::{
    ConflictDocument, ConflictState, RegionChoice, SideState, MAX_CONFLICT_BYTES,
};

use super::theme::Theme;
use super::widgets::{
    button, compact_button, divider, error_note, quiet_note, section_heading, set_disabled,
    ButtonVariant,
};

fn backend_label(state: &AppState) -> &'static str {
    state.conflict_backend().as_str()
}

fn role_group(role: &crate::conflicts::ConflictRole) -> (&'static str, &'static str) {
    match role {
        crate::conflicts::ConflictRole::Record { .. } => ("records", "record"),
        crate::conflicts::ConflictRole::Rationale { .. } => ("rationales", "rationale"),
        crate::conflicts::ConflictRole::Claim { .. } => ("claims", "claim"),
        crate::conflicts::ConflictRole::Other => ("other", "other"),
    }
}

/// The left rail in conflict mode.
pub fn conflict_pane(state: &AppState, t: &Theme) -> El {
    let count = state.conflict_count();
    let mut pane = col()
        .key("conflict-mode")
        .w_full()
        .h_full()
        .min_h(0.0)
        .gap(6.0)
        .padding(8.0)
        .fill(t.base.card)
        .child(
            row()
                .key("conflict-header")
                .w_full()
                .items_center()
                .gap(6.0)
                .child(
                    section_heading(
                        &format!("conflicts {count} · {}", backend_label(state)),
                        t,
                    )
                    .grow(1.0),
                )
                .child(
                    button("↻", ButtonVariant::Icon, t)
                        .key("conflict-refresh")
                        .label("refresh conflicts")
                        .on_press(|s: &mut AppState| s.request_reload()),
                )
                .child(
                    button("✕", ButtonVariant::Icon, t)
                        .key("conflict-close")
                        .label("close conflicts")
                        .on_press(|s: &mut AppState| s.close_conflict_mode()),
                ),
        )
        .child(conflict_list(state, t));

    if let Some(notice) = &state.conflicts.notice {
        pane = pane.child(divider(t)).child(
            el().key("conflict-notice")
                .w_full()
                .min_w(0.0)
                .padding(6.0)
                .radius(t.radius_sm)
                .fill(t.surface_raised)
                .border(1.0, t.border_subtle)
                .child(
                    text(notice.clone())
                        .font(t.text_caption())
                        .color(if state.conflicts.notice_error {
                            t.danger
                        } else {
                            t.ok
                        })
                        .truncate()
                        .min_w(0.0),
                ),
        );
    }
    pane
}

fn conflict_list(state: &AppState, t: &Theme) -> El {
    let mut list = col()
        .key("conflict-list")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .gap(2.0)
        .scroll(ScrollSpec::default());
    match &state.conflicts.state {
        ConflictState::NoVcs => {
            return list.child(
                text("no repository — conflicts need jj or git")
                    .font(type_::BODY)
                    .color(t.base.text_secondary)
                    .padding(6.0),
            );
        }
        ConflictState::Clean => {
            return list.child(
                text("no unresolved conflicts")
                    .font(type_::BODY)
                    .color(t.base.text_secondary)
                    .padding(6.0),
            );
        }
        ConflictState::Refused(refusal) => {
            return list.child(
                text(refusal.to_string())
                    .font(type_::MONO_CAPTION)
                    .color(t.danger)
                    .padding(6.0),
            );
        }
        ConflictState::Ready(rows) => {
            let mut last_group = "";
            for (index, entry) in rows.iter().enumerate() {
                let (group, role) = role_group(&entry.role);
                if group != last_group {
                    list = list.child(section_heading(group, t));
                    last_group = group;
                }
                let selected = state.conflicts.selected == Some(index);
                let path = entry.path.clone();
                let mut detail = format!("{} · {role}", entry.path);
                if let Some(sides) = entry.side_count {
                    detail.push_str(&format!(" · {sides}-sided"));
                }
                list = list.child(
                    row()
                        .key(format!("conflict-row-{}", entry.path))
                        .w_full()
                        .min_w(0.0)
                        .min_h(26.0)
                        .px(6.0)
                        .gap(6.0)
                        .items_center()
                        .radius(t.radius_sm)
                        .fill(if selected {
                            t.accent_selected
                        } else {
                            Color::TRANSPARENT
                        })
                        .hover_fill(t.hover)
                        .press_fill(t.pressed)
                        .focusable(true)
                        .focus_ring(2.0, -2.0, t.accent)
                        .cursor(rune::Cursor::Pointer)
                        .role("button")
                        .label(format!("select conflict {}", entry.path))
                        .on_press(move |s: &mut AppState| {
                            s.conflicts.selected = Some(index);
                            crate::background::start_conflict_load(s, &path);
                        })
                        .child(
                            text(detail)
                                .font(t.text_caption())
                                .color(t.text)
                                .truncate()
                                .min_w(0.0)
                                .grow(1.0),
                        ),
                );
            }
        }
    }
    list
}

// ---------------------------------------------------------------------------
// Centre workspace
// ---------------------------------------------------------------------------

/// The centre workspace in conflict mode. Always keyed `conflict-document` so
/// the pane's presence is stable while a document loads.
pub fn workspace(state: &AppState, t: &Theme) -> El {
    let mut pane = col()
        .key("conflict-document")
        .w_full()
        .h_full()
        .min_h(0.0)
        .fill(t.canvas);

    let Some(entry) = state.selected_conflict_row() else {
        return pane.child(
            text("select a conflict")
                .font(type_::BODY)
                .color(t.base.text_secondary)
                .padding(16.0),
        );
    };
    let path = entry.path.clone();
    let role = role_group(&entry.role).1.to_string();
    let editor_path = path.clone();

    pane = pane.child(
        col()
            .key("conflict-workspace-header")
            .w_full()
            .min_w(0.0)
            .min_h(32.0)
            .px(10.0)
            .py(6.0)
            .gap(4.0)
            .fill(t.surface)
            .child(
                row()
                    .w_full()
                    .min_w(0.0)
                    .items_center()
                    .gap(6.0)
                    .child(
                        text(path.clone())
                            .font(t.text_title())
                            .color(t.text)
                            .truncate()
                            .min_w(0.0)
                            .grow(1.0),
                    )
                    .child(
                        text(role)
                            .font(type_::MONO_CAPTION)
                            .color(t.accent)
                            .truncate()
                            .min_w(0.0),
                    )
                    .child(
                        text(backend_label(state))
                            .font(type_::MONO_CAPTION)
                            .color(t.base.text_secondary)
                            .truncate()
                            .min_w(0.0),
                    )
                    .child(
                        button("✕", ButtonVariant::Icon, t)
                            .key("conflict-workspace-close")
                            .label("close conflict workspace")
                            .on_press(close_workspace),
                    ),
            )
            .child(
                row()
                    .key("conflict-workspace-actions")
                    .w_full()
                    .min_w(0.0)
                    .items_center()
                    .flex_wrap()
                    .gap(4.0)
                    .child(
                        compact_button("open editor", ButtonVariant::Secondary, t)
                            .key("conflict-open-editor")
                            .label("open working file in editor")
                            .on_press(move |s: &mut AppState, tx: &mut rune::Tx| {
                                open_working_file(s, tx, &editor_path);
                            }),
                    )
                    .child(if state.conflicts.document.is_some() {
                        resolution_button(
                            "mark resolved",
                            "conflict-mark-resolved",
                            state,
                            t,
                            crate::background::ResolveRequest::MarkResolved,
                        )
                    } else {
                        el().w(0.0)
                    }),
            ),
    );
    pane = pane.child(
        el().key("conflict-workspace-divider")
            .w_full()
            .h(1.0)
            .fill(t.border),
    );

    if state.conflicts.loading {
        return pane.child(
            quiet_note("loading conflict…", t.text_secondary, t)
                .key("conflict-workspace-note")
                .padding(16.0),
        );
    }
    if let Some(error) = &state.conflicts.load_error {
        return pane.child(
            error_note(error, t)
                .key("conflict-workspace-note")
                .padding(16.0),
        );
    }
    let Some(document) = &state.conflicts.document else {
        return pane.child(
            quiet_note("loading conflict…", t.text_secondary, t)
                .key("conflict-workspace-note")
                .padding(16.0),
        );
    };

    let mut body = col()
        .key("conflict-workspace-body")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .gap(4.0)
        .padding(10.0)
        .scroll(ScrollSpec::default());

    if let Some(stack) = state.conflict_stack() {
        body = body.child(conflict_versions(state, &stack, t));
    }
    body = body.child(document_sides(state, document, t));
    body = body.child(divider(t).key("conflict-sides-divider"));
    body = body.child(raw_working_file(document, t));
    if !document.regions.is_empty() {
        body = body.child(divider(t).key("conflict-regions-divider"));
        body = body.child(region_merge(state, document, t));
    }
    if state.conflicts.resolving {
        body = body.child(
            text("resolving…")
                .key("conflict-resolving")
                .font(type_::MONO_CAPTION)
                .color(t.warn),
        );
    }
    pane.child(body)
}

/// A `deccy` action or an agent run blocks every resolution button.
fn resolution_busy(state: &AppState) -> bool {
    state.running.is_some() || state.agent.running || state.conflicts.resolving
}

/// One whole-side resolution control, disabled while busy.
fn resolution_button(
    label: &str,
    key: &str,
    state: &AppState,
    t: &Theme,
    request: crate::background::ResolveRequest,
) -> El {
    let busy = resolution_busy(state);
    let mut control = super::widgets::button_with_disabled(
        label,
        ButtonVariant::Secondary,
        busy,
        t,
    )
    .key(key.to_string())
    .label(label.to_string())
    .h(22.0)
    .min_h(22.0)
    .py(1.0)
    .px(t.space_2)
    .max_w_full()
    .min_w(0.0);
    if !busy {
        control = control.on_press(move |s: &mut AppState| {
            crate::background::start_conflict_resolve(s, request.clone());
        });
    }
    control
}

/// Open the conflicted working file in the built-in editor (only when it
/// exists), through the conflict path validator.
fn open_working_file(state: &mut AppState, tx: &mut rune::Tx, path: &str) {
    match crate::conflicts::validate_path(&state.root, path) {
        Ok(safe) => {
            if safe.full.exists() {
                super::editor_pane::open(state, safe.full, tx);
            } else {
                state.conflicts.notice = Some(format!("{} does not exist", safe.relative));
                state.conflicts.notice_error = true;
            }
        }
        Err(refusal) => {
            state.conflicts.notice = Some(refusal.to_string());
            state.conflicts.notice_error = true;
        }
    }
}

fn close_workspace(state: &mut AppState) {
    state.conflicts.selected = None;
    state.conflicts.document = None;
    state.conflicts.load_error = None;
    state.conflicts.region_choices.clear();
    state.conflicts.generation += 1;
}

fn present(state: &SideState) -> String {
    match state {
        SideState::Present(bytes) => format!("present ({} bytes)", bytes.len()),
        SideState::Absent => "absent".to_string(),
    }
}

/// The conflict's versions as one stack: base first, then every VCS side,
/// with `take this version` only in conflict context for side versions.
fn conflict_versions(state: &AppState, stack: &crate::conflicts::ConflictStack, t: &Theme) -> El {
    let busy = resolution_busy(state);
    let mut section = col()
        .key("conflict-stack")
        .w_full()
        .gap(2.0)
        .child(section_heading("versions", t).key("conflict-stack-title"));
    for (index, version) in stack.versions.iter().enumerate() {
        section = section.child(
            text(format!(
                "{} · {}",
                version.label,
                if version.is_absent() {
                    "absent"
                } else {
                    "present"
                }
            ))
            .key(format!("conflict-version-{index}"))
            .font(type_::MONO_CAPTION)
            .color(t.base.text_secondary)
            .truncate()
            .min_w(0.0),
        );
        if state.can_take_conflict_version(index) {
            let mut control = compact_button(
                "take this version",
                ButtonVariant::Ghost,
                t,
            )
            .key(format!("conflict-take-version-{index}"))
            .label("take this conflict version");
            if busy {
                control = set_disabled(control, true);
            } else {
                control = control.on_press(move |s: &mut AppState| {
                    s.take_conflict_version(index);
                });
            }
            // Start-aligned, intrinsic-width action rather than a full-width
            // bar stretching across the workspace.
            section = section.child(
                row()
                    .w_full()
                    .min_w(0.0)
                    .items_center()
                    .child(control),
            );
        }
    }
    section
}

fn document_sides(state: &AppState, document: &ConflictDocument, t: &Theme) -> El {
    let mut sides = col().key("conflict-sides").w_full().gap(2.0);
    sides = sides.child(section_heading("sides", t).key("conflict-sides-heading"));
    sides = sides.child(match &document.base {
        Some(base) => row()
            .key("conflict-side-base")
            .w_full()
            .min_h(26.0)
            .px(6.0)
            .gap(8.0)
            .items_center()
            .child(
                text(format!("{}: {}", base.label, present(&base.state)))
                    .font(type_::MONO_CAPTION)
                    .color(t.base.text_secondary)
                    .truncate()
                    .min_w(0.0)
                    .grow(1.0),
            ),
        // The VCS materialized no base: say so instead of omitting the row.
        None => row()
            .key("conflict-side-base")
            .w_full()
            .min_h(26.0)
            .px(6.0)
            .gap(8.0)
            .items_center()
            .child(
                text("base: absent")
                    .font(type_::MONO_CAPTION)
                    .color(t.base.text_secondary)
                    .truncate()
                    .min_w(0.0)
                    .grow(1.0),
            ),
    });
    let busy = resolution_busy(state);
    for (index, side) in document.sides.iter().enumerate() {
        let mut take = compact_button("take side", ButtonVariant::Secondary, t)
            .key(format!("conflict-take-side-{index}"))
            .label(format!("take side {index}"))
            .min_w(0.0)
            .max_w_full();
        if busy {
            take = set_disabled(take, true);
        } else {
            take = take.on_press(move |s: &mut AppState| {
                crate::background::start_conflict_resolve(
                    s,
                    crate::background::ResolveRequest::TakeSide(index),
                );
            });
        }
        // Stack the side label above its take-side action: at the narrowest
        // workspace (~155px) a single row starves the label, making the
        // "ours" and "theirs" rows look identical next to `take side`.
        sides = sides.child(
            col()
                .key(format!("conflict-side-{index}"))
                .w_full()
                .min_w(0.0)
                .min_h(28.0)
                .px(6.0)
                .py(4.0)
                .gap(2.0)
                .radius(4.0)
                .on_press(|_: &mut AppState, _: &mut rune::Tx| {})
                .child(
                    text(format!("{}: {}", side.label, present(&side.state)))
                        .font(type_::MONO_CAPTION)
                        .color(t.base.text)
                        .truncate()
                        .w_full()
                        .min_w(0.0),
                )
                .child(
                    row()
                        .w_full()
                        .min_w(0.0)
                        .items_center()
                        .child(take),
                ),
        );
    }
    sides
}

fn raw_working_file(document: &ConflictDocument, t: &Theme) -> El {
    let mut section = col()
        .key("conflict-raw")
        .w_full()
        .gap(2.0)
        .child(section_heading("working file", t).key("conflict-raw-heading"));
    match document.kind {
        crate::conflicts::ConflictContentKind::Binary => {
            section = section.child(
                text("binary conflict — no text preview")
                    .key("conflict-raw-note")
                    .font(type_::MONO_CAPTION)
                    .color(t.warn),
            );
        }
        crate::conflicts::ConflictContentKind::TooLarge => {
            section = section.child(
                text(format!(
                    "too large to preview (ceiling {MAX_CONFLICT_BYTES} bytes)"
                ))
                .key("conflict-raw-note")
                .font(type_::MONO_CAPTION)
                .color(t.warn),
            );
        }
        crate::conflicts::ConflictContentKind::Text => match &document.raw {
            Some(raw) => {
                if !document.regions.is_empty() {
                    section = section.child(
                        text(format!("{} conflict region(s)", document.regions.len()))
                            .key("conflict-raw-regions")
                            .font(type_::MONO_CAPTION)
                            .color(t.base.text_secondary),
                    );
                }
                section = section.child(
                    text(raw.clone())
                        .key("conflict-raw-text")
                        .font(type_::MONO_CAPTION)
                        .color(t.base.text)
                        .selectable(true)
                        .w_full(),
                );
            }
            None => {
                section = section.child(
                    text("no working file")
                        .key("conflict-raw-note")
                        .font(type_::MONO_CAPTION)
                        .color(t.base.text_secondary),
                );
            }
        },
    }
    section
}

fn region_merge(state: &AppState, document: &ConflictDocument, t: &Theme) -> El {
    let mut section = col()
        .key("conflict-regions")
        .w_full()
        .gap(4.0)
        .child(section_heading("merge by region", t).key("conflict-regions-heading"));
    let choices = &state.conflicts.region_choices;
    for (index, region) in document.regions.iter().enumerate() {
        let mut buttons = row()
            .w_full()
            .min_w(0.0)
            .gap(4.0)
            .items_center()
            .flex_wrap();
        for (side, _) in region.sides.iter().enumerate() {
            let label = document
                .sides
                .get(side)
                .map(|side| side.label.clone())
                .unwrap_or_else(|| format!("side {side}"));
            let chosen = choices.get(index) == Some(&Some(RegionChoice::Side(side)));
            buttons = buttons.child(
                compact_button(
                    &format!("side {side} · {label}"),
                    if chosen {
                        ButtonVariant::Primary
                    } else {
                        ButtonVariant::Secondary
                    },
                    t,
                )
                .key(format!("conflict-region-{index}-side-{side}"))
                .label(format!("choose side {side} · {label}"))
                .min_w(0.0)
                .max_w_full()
                .on_press(move |s: &mut AppState| {
                    if let Some(slot) = s.conflicts.region_choices.get_mut(index) {
                        *slot = Some(RegionChoice::Side(side));
                    }
                }),
            );
        }
        if region.sides.len() >= 2 {
            let chosen = choices.get(index) == Some(&Some(RegionChoice::Both));
            buttons = buttons.child(
                compact_button(
                    "both",
                    if chosen {
                        ButtonVariant::Primary
                    } else {
                        ButtonVariant::Secondary
                    },
                    t,
                )
                .key(format!("conflict-region-{index}-both"))
                .label(format!("choose both sides for region {}", index + 1))
                .min_w(0.0)
                .max_w_full()
                .on_press(move |s: &mut AppState| {
                    if let Some(slot) = s.conflicts.region_choices.get_mut(index) {
                        *slot = Some(RegionChoice::Both);
                    }
                }),
            );
        }
        if region.base.is_some() {
            let chosen = choices.get(index) == Some(&Some(RegionChoice::Base));
            buttons = buttons.child(
                compact_button(
                    "base",
                    if chosen {
                        ButtonVariant::Primary
                    } else {
                        ButtonVariant::Secondary
                    },
                    t,
                )
                .key(format!("conflict-region-{index}-base"))
                .label(format!("choose base for region {}", index + 1))
                .min_w(0.0)
                .max_w_full()
                .on_press(move |s: &mut AppState| {
                    if let Some(slot) = s.conflicts.region_choices.get_mut(index) {
                        *slot = Some(RegionChoice::Base);
                    }
                }),
            );
        }
        section = section.child(
            col()
                .key(format!("conflict-region-{index}"))
                .w_full()
                .gap(2.0)
                .child(
                    text(format!("region {}", index + 1))
                        .key(format!("conflict-region-{index}-label"))
                        .font(type_::MONO_CAPTION)
                        .color(t.base.text_secondary),
                )
                .child(buttons.key(format!("conflict-region-{index}-buttons"))),
        );
    }

    let complete = !choices.is_empty() && choices.iter().all(Option::is_some);
    if complete {
        // A live preview of the merged file while every region has a choice.
        if let Ok(bytes) = crate::conflicts::resolve_regions(document, choices) {
            section = section.child(
                text(String::from_utf8_lossy(&bytes).into_owned())
                    .key("conflict-merged-preview")
                    .font(type_::MONO_CAPTION)
                    .color(t.base.text_secondary)
                    .w_full(),
            );
        }
    }
    let busy = resolution_busy(state);
    let can_apply = complete && !busy;
    section = section.child(
        row()
            .key("conflict-regions-apply")
            .w_full()
            .min_w(0.0)
            .items_center()
            .flex_wrap()
            .gap(8.0)
            .child(
                text(if complete {
                    "every region has a choice".to_string()
                } else {
                    "choose a side for every region".to_string()
                })
                .font(type_::MONO_CAPTION)
                .color(t.base.text_secondary)
                .truncate()
                .min_w(0.0)
                .grow(1.0),
            )
            .child({
                let mut control = compact_button(
                    "apply regions",
                    if can_apply {
                        ButtonVariant::Primary
                    } else {
                        ButtonVariant::Secondary
                    },
                    t,
                )
                .key("conflict-apply-regions")
                .label("apply region choices")
                .min_w(0.0)
                .max_w_full();
                if can_apply {
                    control = control.on_press(|s: &mut AppState| {
                        let choices = s.conflicts.region_choices.clone();
                        crate::background::start_conflict_resolve(
                            s,
                            crate::background::ResolveRequest::Regions(choices),
                        );
                    });
                } else {
                    control = set_disabled(control, true);
                }
                control
            }),
    );
    section
}
