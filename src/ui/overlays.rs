//! Popovers, menus and modal dialogs: actions, filters, settings, the agent
//! composer, and the card context/hover cards.
//!
//! Every overlay is a normal element in the same tree, positioned with
//! `El::anchored` against a keyed trigger (or a full-window modal layer). The
//! root view appends them after the shell so they paint above it.

use rune::tok::type_;
use rune::{col, el, row, text, text_input, Align, El, ScrollSpec, Side};

use crate::actions::{self, Action};
use crate::agent_ui;
use crate::app_state::AppState;
use crate::settings::GroupLayout;

use super::theme::Theme;
use super::widgets::{badge, check_row, divider, heading, menu_row, toolbar_button};

/// All open overlays, back to front (modals last).
pub fn overlays(state: &AppState, t: &Theme) -> Vec<El> {
    let mut layers = Vec::new();
    if let Some(menu) = actions_menu(state, t) {
        layers.push(menu);
    }
    if let Some(menu) = filters_menu(state, t) {
        layers.push(menu);
    }
    if let Some(card) = hover_card(state, t) {
        layers.push(card);
    }
    if let Some(menu) = context_menu(state, t) {
        layers.push(menu);
    }
    if let Some(menu) = claim_context_menu(state, t) {
        layers.push(menu);
    }
    if let Some(modal) = settings_modal(state, t) {
        layers.push(modal);
    }
    if let Some(modal) = agent_composer(state, t) {
        layers.push(modal);
    }
    layers
}

fn popover(key: &str, anchor: &str, t: &Theme, width: f32) -> El {
    col()
        .key(key)
        .anchored(anchor, Side::Bottom, Align::Start, 6.0)
        .w(width)
        .max_h(520.0)
        .padding(6.0)
        .gap(1.0)
        .radius(8.0)
        .fill(t.base.card)
        .border(1.0, t.border)
        .on_escape(|s: &mut AppState, _| {
            s.panels.actions_open = false;
            s.panels.filters_open = false;
        })
}

fn actions_menu(state: &AppState, t: &Theme) -> Option<El> {
    if !state.panels.actions_open {
        return None;
    }
    let mut menu = popover("actions-menu", "actions-button", t, 260.0);
    if state.on_revision_basis() {
        let note = if state.diff.open {
            "this diff shows a revision — actions need the working tree"
        } else {
            "the history lens is showing a revision — return to the working tree first"
        };
        menu = menu.child(
            text(note)
                .key("actions-revision-note")
                .font(type_::BODY)
                .color(t.base.text_secondary)
                .padding(8.0),
        );
    } else {
        let available = state
            .model
            .as_ref()
            .map(|model| actions::available_actions(model, state.selection.primary()));
        if let Some(available) = available {
            for action in available {
                let label = action.label();
                let key = format!("action-{}", label.replace(' ', "-"));
                menu = menu.child(
                    menu_row(&label, t)
                        .key(key)
                        .disabled(state.agent.running || state.agent.starting)
                        .on_press(move |s: &mut AppState| {
                            s.panels.actions_open = false;
                            crate::background::start_action(s, action.clone());
                        }),
                );
            }
        } else {
            menu = menu.child(
                text("no store loaded")
                    .font(type_::BODY)
                    .color(t.base.text_secondary)
                    .padding(8.0),
            );
        }
    }
    let conflicts = state.conflict_count();
    let diff_open = state.diff.open;
    let mut expand_all = menu_row("expand all", t).key("action-expand-all");
    let mut collapse_all = menu_row("collapse all", t).key("action-collapse-all");
    if diff_open {
        expand_all = expand_all.disabled(true);
        collapse_all = collapse_all.disabled(true);
    } else {
        expand_all = expand_all.on_press(|s: &mut AppState| {
            s.panels.actions_open = false;
            s.expand_all();
        });
        collapse_all = collapse_all.on_press(|s: &mut AppState| {
            s.panels.actions_open = false;
            s.collapse_all();
        });
    }
    menu.child(divider(t))
        .child(expand_all)
        .child(collapse_all)
        .child(
            menu_row(&format!("conflicts ({conflicts})"), t)
                .key("action-conflicts")
                .on_press(|s: &mut AppState| {
                    s.panels.actions_open = false;
                    s.toggle_conflict_mode();
                }),
        )
        .child(
            menu_row(
                if diff_open { "diff (on)" } else { "diff" },
                t,
            )
            .key("action-diff")
            .on_press(|s: &mut AppState| {
                s.panels.actions_open = false;
                s.toggle_diff();
            }),
        )
        .into()
}

fn filters_menu(state: &AppState, t: &Theme) -> Option<El> {
    if !state.panels.filters_open {
        return None;
    }
    let filters = state.panels.filters;
    let hide = state.settings.hide_evaluation;
    Some(
        popover("filters-menu", "filters-button", t, 220.0)
            .child(
                check_row("stale", filters.stale, t)
                    .key("filter-stale")
                    .on_press(|s: &mut AppState| {
                        s.panels.filters.stale = !s.panels.filters.stale;
                    }),
            )
            .child(
                check_row("drift", filters.drift, t)
                    .key("filter-drift")
                    .on_press(|s: &mut AppState| {
                        s.panels.filters.drift = !s.panels.filters.drift;
                    }),
            )
            .child(
                check_row("problems", filters.problems, t)
                    .key("filter-problems")
                    .on_press(|s: &mut AppState| {
                        s.panels.filters.problems = !s.panels.filters.problems;
                    }),
            )
            .child(divider(t))
            .child(
                check_row("hide connectors", hide, t)
                    .key("filter-hide-connectors")
                    .on_press(|s: &mut AppState| {
                        s.settings.hide_evaluation = !s.settings.hide_evaluation;
                        s.panels.settings_dirty = true;
                        s.rebuild_layout();
                    }),
            )
            .child(
                check_row("group by type", state.settings.group_by_type, t)
                    .key("filter-group-by-type")
                    .on_press(|s: &mut AppState| {
                        s.settings.group_by_type = !s.settings.group_by_type;
                        s.panels.settings_dirty = true;
                        s.rebuild_layout();
                    }),
            )
            .child(menu_row("clear filters", t).on_press(|s: &mut AppState| {
                s.panels.filters = Default::default();
            })),
    )
}

fn hover_card(state: &AppState, t: &Theme) -> Option<El> {
    let id = state.panels.hover_card.as_deref()?;
    if state.panels.context_menu.is_some() {
        return None;
    }
    let model = state.model.as_ref()?;
    let node = model.nodes.get(id)?;
    let mut card = col()
        .key("hover-card")
        .anchored(format!("card-{id}"), Side::Right, Align::Start, 8.0)
        .anchored_unscaled()
        .w(320.0)
        .padding(8.0)
        .gap(4.0)
        .radius(8.0)
        .fill(t.base.card)
        .border(1.0, t.border)
        .child(
            text(node.title.clone())
                .font(type_::TITLE)
                .color(t.base.text),
        )
        .child(
            row()
                .gap(6.0)
                .items_center()
                .child(
                    text(node.short.clone())
                        .font(type_::MONO_CAPTION)
                        .color(t.accent),
                )
                .child(
                    text(match node.kind {
                        deccy::record::Kind::Decision => "decision",
                        deccy::record::Kind::Connector => "connector",
                    })
                    .font(type_::MONO_CAPTION)
                    .color(t.base.text_secondary),
                ),
        );
    let mut hints = Vec::new();
    if node.bad.stale > 0 {
        hints.push(format!("stale {}", node.bad.stale));
    }
    if node.bad.drift > 0 {
        hints.push(format!("drift {}", node.bad.drift));
    }
    if node.bad.unpinned > 0 {
        hints.push(format!("unpinned {}", node.bad.unpinned));
    }
    if node.bad.dangling > 0 {
        hints.push(format!("dangling {}", node.bad.dangling));
    }
    if !hints.is_empty() {
        card = card.child(
            text(hints.join(" · "))
                .font(type_::MONO_CAPTION)
                .color(t.warn),
        );
    }
    Some(card)
}

fn context_menu(state: &AppState, t: &Theme) -> Option<El> {
    let id = state.panels.context_menu.clone()?;
    // Inspect what the canvas shows: a diff's `to` graph (with removed cards)
    // rather than the working-tree model behind it.
    let model = state.active_model();
    let node = model.and_then(|model| model.nodes.get(&id));
    let selected_count = state.selection.len().max(1);
    let mut menu = col()
        .key("context-menu")
        .anchored(format!("card-{id}"), Side::Right, Align::Start, 6.0)
        .anchored_unscaled()
        .w(240.0)
        .padding(6.0)
        .gap(1.0)
        .radius(8.0)
        .fill(t.base.card)
        .border(1.0, t.border)
        .on_escape(|s: &mut AppState, _| s.panels.context_menu = None);

    // `ask agent` is a working-tree affordance: absent on a revision basis.
    if state.can_mutate() {
        let ask_label = format!("ask agent ({selected_count})…");
        menu = menu.child(menu_row(&ask_label, t).on_press(|s: &mut AppState| {
            s.panels.context_menu = None;
            s.agent.composer_open = true;
        }));
    }

    let copy_id = id.clone();
    menu = menu.child(menu_row("copy id", t).on_press(
        move |s: &mut AppState, tx: &mut rune::Tx| {
            s.panels.context_menu = None;
            tx.copy(copy_id.clone());
            let toast = s
                .active_model()
                .map(|model| actions::copy_toast(model, &copy_id))
                .unwrap_or_else(|| {
                    format!("copied {}", &copy_id.chars().take(8).collect::<String>())
                });
            s.panels.toast = Some(toast);
            s.toast_due = Some(tx.clock() + 2.0);
            tx.wake_after(std::time::Duration::from_secs(2));
        },
    ));

    let first_claim = node.and_then(|node| node.claims.first().map(|claim| claim.path.clone()));
    let rationale = node.and_then(|node| node.rationale.clone());
    match first_claim {
        Some(claim) => {
            menu = menu.child(
                menu_row("open claims in editor", t)
                    .key("card-menu-open-claims")
                    .on_press(move |s: &mut AppState, tx: &mut rune::Tx| {
                        s.panels.context_menu = None;
                        super::editor_pane::open_claim(s, &claim, tx);
                    }),
            );
        }
        None => {
            menu = menu.child(
                menu_row("open claims in editor", t)
                    .key("card-menu-open-claims")
                    .disabled(true),
            );
        }
    }
    match rationale {
        Some(pointer) => {
            menu = menu.child(
                menu_row("open rationale in editor", t)
                    .key("card-menu-open-rationale")
                    .on_press(move |s: &mut AppState, tx: &mut rune::Tx| {
                        s.panels.context_menu = None;
                        super::editor_pane::open_rationale(s, &pointer, tx);
                    }),
            );
        }
        None => {
            menu = menu.child(
                menu_row("open rationale in editor", t)
                    .key("card-menu-open-rationale")
                    .disabled(true),
            );
        }
    }

    let is_expanded = state.expansion.is_expanded(&id);
    let expand_id = id.clone();
    let expand_row = menu_row(if is_expanded { "collapse" } else { "expand" }, t)
        .key("card-menu-expand");
    menu = menu.child(if state.diff.open {
        // Expansion is frozen while a diff overlay is displayed.
        expand_row.disabled(true)
    } else {
        expand_row.on_press(move |s: &mut AppState| {
            s.panels.context_menu = None;
            s.toggle_expansion(&expand_id);
        })
    });
    let centre_id = id.clone();
    menu = menu.child(
        menu_row("centre on card", t).on_press(move |s: &mut AppState| {
            s.panels.context_menu = None;
            s.graph.focused = Some(centre_id.clone());
            s.selection
                .select_only(&centre_id, &super::selectable_order(s));
            s.refresh_rationale_cache();
            // Actually move the viewport: pin the current/fitted camera at the
            // card's centre so the selected card lands in the middle of the pane.
            super::keys::centre_selected(s);
        }),
    );
    if node.is_some() {
        let validate = menu_row("validate store", t).key("card-menu-validate");
        menu = menu.child(divider(t)).child(if state.on_revision_basis() {
            // A revision has no working tree to validate.
            validate.disabled(true)
        } else {
            validate.on_press(|s: &mut AppState| {
                s.panels.context_menu = None;
                crate::background::start_action(s, Action::Validate);
            })
        });
    }
    Some(menu)
}

/// Right-click menu for a claim row in Details: open the file in the editor or
/// copy its resolved filesystem path.
fn claim_context_menu(state: &AppState, t: &Theme) -> Option<El> {
    let path = state.panels.claim_menu.clone()?;
    let open_path = path.clone();
    let copy_path = path.clone();
    Some(
        col()
            .key("claim-context-menu")
            .anchored(format!("claim-{path}"), Side::Right, Align::Start, 4.0)
            .anchored_unscaled()
            .w(220.0)
            .padding(6.0)
            .gap(1.0)
            .radius(8.0)
            .fill(t.base.card)
            .border(1.0, t.border)
            .on_escape(|s: &mut AppState, _| s.panels.claim_menu = None)
            .child(
                menu_row("open in editor", t)
                    .key("claim-menu-open")
                    .on_press(move |s: &mut AppState, tx: &mut rune::Tx| {
                        s.panels.claim_menu = None;
                        super::editor_pane::open_claim(s, &open_path, tx);
                    }),
            )
            .child(
                menu_row("copy claim path", t)
                    .key("claim-menu-copy")
                    .on_press(move |s: &mut AppState, tx: &mut rune::Tx| {
                        s.panels.claim_menu = None;
                        match super::editor_pane::claim_path(s, &copy_path) {
                            Ok(path) => {
                                let shown = path.display().to_string();
                                tx.copy(shown.clone());
                                s.panels.toast = Some(format!("copied {shown}"));
                                s.toast_due = Some(tx.clock() + 2.0);
                                tx.wake_after(std::time::Duration::from_secs(2));
                            }
                            Err(error) => s.panels.toast = Some(error),
                        }
                    }),
            ),
    )
}

fn settings_modal(state: &AppState, t: &Theme) -> Option<El> {
    if !state.panels.settings_open {
        return None;
    }
    let settings = &state.settings;
    let agent = settings
        .agent
        .as_ref()
        .map(|config| agent_ui::command_preview(&config.command))
        .unwrap_or_else(|| "no agent configured".to_string());
    Some(
        el().key("settings-modal")
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .center()
            .fill(t.overlay)
            .modal(true, |s: &mut AppState| s.panels.settings_open = false)
            .child(
                col()
                    .key("settings-dialog")
                    .w(560.0)
                    .max_h_full()
                    .padding(16.0)
                    .gap(8.0)
                    .radius(10.0)
                    .fill(t.base.card)
                    .border(1.0, t.border)
                    .child(
                        row()
                            .w_full()
                            .items_center()
                            .child(heading("settings", t).grow(1.0))
                            .child(toolbar_button("close", t).on_press(|s: &mut AppState| {
                                s.panels.settings_open = false;
                            })),
                    )
                    .child(divider(t))
                    .child(
                        row()
                            .w_full()
                            .items_center()
                            .gap(8.0)
                            .child(
                                text(".deccy/settings.json")
                                    .font(type_::MONO_CAPTION)
                                    .color(t.base.text_secondary)
                                    .grow(1.0),
                            )
                            .child(
                                toolbar_button("open settings.json", t)
                                    .key("open-settings-json")
                                    .on_press(|s: &mut AppState, tx: &mut rune::Tx| {
                                        s.panels.settings_open = false;
                                        super::editor_pane::open_settings(s, tx);
                                    }),
                            ),
                    )
                    .child(toggle_row(
                        "hide connectors",
                        settings.hide_evaluation,
                        t,
                        |s: &mut AppState| {
                            s.settings.hide_evaluation = !s.settings.hide_evaluation;
                            s.panels.settings_dirty = true;
                            s.rebuild_layout();
                        },
                    ))
                    .child(toggle_row(
                        "group by type",
                        settings.group_by_type,
                        t,
                        |s: &mut AppState| {
                            s.settings.group_by_type = !s.settings.group_by_type;
                            s.panels.settings_dirty = true;
                            s.rebuild_layout();
                        },
                    ))
                    .child(
                        text("group layout")
                            .font(type_::LABEL)
                            .color(t.base.text_secondary),
                    )
                    .child(
                        row()
                            .gap(4.0)
                            .child(toolbar_button("lanes", t).on_press(|s: &mut AppState| {
                                s.settings.group_layout = GroupLayout::Lanes;
                                s.panels.settings_dirty = true;
                                s.rebuild_layout();
                            }))
                            .child(toolbar_button("clusters", t).on_press(|s: &mut AppState| {
                                s.settings.group_layout = GroupLayout::Clusters;
                                s.panels.settings_dirty = true;
                                s.rebuild_layout();
                            })),
                    )
                    .child(divider(t))
                    .child(
                        text("agent command")
                            .font(type_::LABEL)
                            .color(t.base.text_secondary),
                    )
                    .child(
                        text(agent)
                            .font(type_::BODY.mono())
                            .color(t.base.text)
                            .w_full(),
                    )
                    .child(if let Some(error) = &settings.agent_error {
                        text(error.clone()).font(type_::BODY).color(t.danger)
                    } else {
                        el().h(0.0)
                    }),
            ),
    )
}

fn toggle_row<F>(label: &str, value: bool, t: &Theme, f: F) -> El
where
    F: Fn(&mut AppState) + 'static,
{
    row()
        .w_full()
        .h(30.0)
        .px(8.0)
        .radius(5.0)
        .items_center()
        .gap(8.0)
        .on_press(move |s: &mut AppState| f(s))
        .child(
            text(if value { "✓" } else { " " })
                .font(type_::BODY)
                .color(t.accent),
        )
        .child(text(label).font(type_::BODY).color(t.base.text))
}

fn agent_composer(state: &AppState, t: &Theme) -> Option<El> {
    if !state.agent.composer_open {
        return None;
    }
    let order = super::selectable_order(state);
    let ids = state.selection.ids_in_order(&order);
    let rows = state
        .model
        .as_ref()
        .map(|model| agent_ui::composer_rows(model, &ids))
        .unwrap_or_default();
    let command = state
        .settings
        .agent
        .as_ref()
        .map(|config| agent_ui::command_preview(&config.command))
        .unwrap_or_else(|| "no agent configured".to_string());
    let blocker = agent_ui::run_blocker(
        rows.len(),
        &state.agent.note,
        state.settings.agent.as_ref(),
        state.settings.agent_error.as_deref(),
        state.agent.running,
        state.running.is_some(),
    );
    let can_run = blocker.is_none();

    let mut selected = col()
        .w_full()
        .gap(2.0)
        .max_h(160.0)
        .scroll(ScrollSpec::default());
    if rows.is_empty() {
        selected = selected.child(
            text("no selected nodes")
                .font(type_::BODY)
                .color(t.base.text_secondary),
        );
    }
    for entry in &rows {
        let remove_id = entry.id.clone();
        selected = selected.child(
            row()
                .w_full()
                .gap(6.0)
                .items_center()
                .child(
                    text(entry.short.clone())
                        .font(type_::MONO_CAPTION)
                        .color(t.accent),
                )
                .child(
                    text(entry.title.clone())
                        .font(type_::BODY)
                        .color(t.base.text)
                        .truncate()
                        .grow(1.0),
                )
                .child(
                    toolbar_button("✕", t)
                        .key(format!("agent-remove-{}", entry.id))
                        .on_press(move |s: &mut AppState| {
                            let order = super::selectable_order(s);
                            s.selection.toggle(&remove_id, &order);
                            s.agent.spawn_error = None;
                            s.refresh_rationale_cache();
                        }),
                ),
        );
    }

    Some(
        el().key("agent-composer")
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .center()
            .fill(t.overlay)
            .modal(true, |s: &mut AppState| s.agent.composer_open = false)
            .child(
                col()
                    .key("agent-dialog")
                    .w(620.0)
                    .max_h_full()
                    .padding(16.0)
                    .gap(8.0)
                    .radius(10.0)
                    .fill(t.base.card)
                    .border(1.0, t.border)
                    .child(
                        row()
                            .w_full()
                            .items_center()
                            .child(heading("ask agent", t).grow(1.0))
                            .child(badge(&format!("{} nodes", rows.len()), t.accent, t)),
                    )
                    .child(divider(t))
                    .child(heading("selection", t))
                    .child(selected)
                    .child(heading("note", t))
                    .child(
                        text_input(&state.agent.note_edit.edit, type_::BODY)
                            .key("agent-note")
                            .min_h(96.0)
                            .padding(8.0)
                            .radius(6.0)
                            .fill(t.canvas)
                            .placeholder("what should the agent do?", t.base.text_secondary)
                            .color(t.base.text)
                            .return_inserts_newline(true)
                            .on_edit(|s: &mut AppState| &mut s.agent.note_edit.edit)
                            .on_input_change(|s: &mut AppState, _| {
                                s.agent.note = s.agent.note_edit.text().to_string();
                            }),
                    )
                    .child(heading("command", t))
                    .child(
                        text(command)
                            .font(type_::BODY.mono())
                            .color(t.base.text_secondary)
                            .w_full(),
                    )
                    .child(if let Some(blocker) = &blocker {
                        text(blocker.clone()).font(type_::BODY).color(t.warn)
                    } else {
                        el().h(0.0)
                    })
                    .child(match &state.agent.spawn_error {
                        Some(error) if Some(error) != blocker.as_ref() => {
                            text(error.clone()).font(type_::BODY).color(t.danger)
                        }
                        _ => el().h(0.0),
                    })
                    .child(
                        row()
                            .w_full()
                            .gap(8.0)
                            .justify_end()
                            .child(toolbar_button("cancel", t).on_press(|s: &mut AppState| {
                                s.agent.composer_open = false;
                            }))
                            .child(toolbar_button("run agent", t).on_press(
                                move |s: &mut AppState| {
                                    if !can_run {
                                        // Keep the composer open and explain why.
                                        if let Some(blocker) = &blocker {
                                            s.agent.composer_context =
                                                Some(s.agent_composer_context());
                                            s.agent.spawn_error = Some(blocker.clone());
                                        }
                                        return;
                                    }
                                    if let Err(error) = super::agent_view::start(s) {
                                        s.agent.composer_context =
                                            Some(s.agent_composer_context());
                                        s.agent.spawn_error = Some(error);
                                    }
                                },
                            )),
                    ),
            ),
    )
}
