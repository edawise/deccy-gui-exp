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
use super::widgets::{
    button, checkbox_row, compact_button, divider, error_note, menu_item,
    menu_item_with_shortcut, quiet_note, section_heading, set_disabled, toggle_row,
    ButtonVariant,
};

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
        .fill(t.surface_overlay)
        .border(1.0, t.border)
        .box_shadow(t.shadow)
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
    if !state.on_revision_basis() {
        let available = state
            .model
            .as_ref()
            .map(|model| actions::available_actions(model, state.selection.primary()));
        if let Some(available) = available {
            for action in available {
                let label = action.label();
                let key = format!("action-{}", label.replace(' ', "-"));
                let item = if label == "validate" {
                    menu_item_with_shortcut(&label, "v", t).key(key)
                } else {
                    menu_item(&label, t).key(key)
                };
                let item = set_disabled(
                    item,
                    state.agent.running || state.agent.starting,
                )
                .on_press(move |s: &mut AppState| {
                    s.panels.actions_open = false;
                    crate::background::start_action(s, action.clone());
                });
                menu = menu.child(item);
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
    let diff_open = state.diff.open;
    let mut expand_all = menu_item("expand all", t).key("action-expand-all");
    let mut collapse_all = menu_item("collapse all", t).key("action-collapse-all");
    if diff_open {
        expand_all = set_disabled(expand_all, true);
        collapse_all = set_disabled(collapse_all, true);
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
        .into()
}

fn filters_menu(state: &AppState, t: &Theme) -> Option<El> {
    if !state.panels.filters_open {
        return None;
    }
    let filters = state.panels.filters;
    Some(
        popover("filters-menu", "filters-button", t, 220.0)
            .child(
                checkbox_row("stale", filters.stale, t)
                    .key("filter-stale")
                    .on_press(|s: &mut AppState| {
                        s.panels.filters.stale = !s.panels.filters.stale;
                    }),
            )
            .child(
                checkbox_row("drift", filters.drift, t)
                    .key("filter-drift")
                    .on_press(|s: &mut AppState| {
                        s.panels.filters.drift = !s.panels.filters.drift;
                    }),
            )
            .child(
                checkbox_row("problems", filters.problems, t)
                    .key("filter-problems")
                    .on_press(|s: &mut AppState| {
                        s.panels.filters.problems = !s.panels.filters.problems;
                    }),
            )
            .child(divider(t))
            .child(menu_item("clear filters", t).key("filter-clear").on_press(
                |s: &mut AppState| {
                    s.panels.filters = Default::default();
                },
            )),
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
        .fill(t.surface_overlay)
        .border(1.0, t.border)
        .box_shadow(t.shadow)
        .child(
            text(node.title.clone())
                .font(t.text_title())
                .color(t.text)
                .w_full()
                .min_w(0.0)
                .wrap_anywhere(),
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
        .fill(t.surface_overlay)
        .border(1.0, t.border)
        .box_shadow(t.shadow)
        .on_escape(|s: &mut AppState, _| s.panels.context_menu = None);

    // `ask agent` is a working-tree affordance: absent on a revision basis.
    if state.can_mutate() {
        let ask_label = format!("ask agent ({selected_count})…");
        menu = menu.child(menu_item(&ask_label, t).on_press(|s: &mut AppState| {
            s.panels.context_menu = None;
            s.agent.composer_open = true;
        }));
    }

    let copy_id = id.clone();
    menu = menu.child(menu_item_with_shortcut("copy id", "⌘C", t).on_press(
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
                menu_item("open claims in editor", t)
                    .key("card-menu-open-claims")
                    .on_press(move |s: &mut AppState, tx: &mut rune::Tx| {
                        s.panels.context_menu = None;
                        super::editor_pane::open_claim(s, &claim, tx);
                    }),
            );
        }
        None => {
            menu = menu.child(
                set_disabled(
                    menu_item("open claims in editor", t).key("card-menu-open-claims"),
                    true,
                ),
            );
        }
    }
    match rationale {
        Some(pointer) => {
            menu = menu.child(
                menu_item("open rationale in editor", t)
                    .key("card-menu-open-rationale")
                    .on_press(move |s: &mut AppState, tx: &mut rune::Tx| {
                        s.panels.context_menu = None;
                        super::editor_pane::open_rationale(s, &pointer, tx);
                    }),
            );
        }
        None => {
            menu = menu.child(
                set_disabled(
                    menu_item("open rationale in editor", t).key("card-menu-open-rationale"),
                    true,
                ),
            );
        }
    }

    let is_expanded = state.effective_expansion().is_expanded(&id);
    let expand_id = id.clone();
    let expand_row =
        menu_item(if is_expanded { "collapse" } else { "expand" }, t).key("card-menu-expand");
    menu = menu.child(if state.diff.open {
        // Expansion is frozen while a diff overlay is displayed.
        set_disabled(expand_row, true)
    } else {
        expand_row.on_press(move |s: &mut AppState| {
            s.panels.context_menu = None;
            s.toggle_expansion(&expand_id);
        })
    });
    let centre_id = id.clone();
    menu = menu.child(
        menu_item("centre on card", t).on_press(move |s: &mut AppState| {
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
        let validate = menu_item("validate store", t).key("card-menu-validate");
        menu = menu.child(divider(t)).child(if state.on_revision_basis() {
            // A revision has no working tree to validate.
            set_disabled(validate, true)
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
            .fill(t.surface_overlay)
            .border(1.0, t.border)
            .box_shadow(t.shadow)
            .on_escape(|s: &mut AppState, _| s.panels.claim_menu = None)
            .child(
                menu_item("open in editor", t)
                    .key("claim-menu-open")
                    .on_press(move |s: &mut AppState, tx: &mut rune::Tx| {
                        s.panels.claim_menu = None;
                        super::editor_pane::open_claim(s, &open_path, tx);
                    }),
            )
            .child(
                menu_item("copy claim path", t)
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
                    .max_w_full()
                    .min_w(0.0)
                    .max_h_full()
                    .padding(16.0)
                    .gap(8.0)
                    .radius(10.0)
                    .fill(t.surface_overlay)
                    .border(1.0, t.border)
                    .box_shadow(t.shadow)
                    .child(
                        row()
                            .w_full()
                            .items_center()
                            .child(
                                text("settings")
                                    .font(t.text_title())
                                    .color(t.text)
                                    .role("heading")
                                    .grow(1.0),
                            )
                            .child(
                                compact_button("close", ButtonVariant::Ghost, t)
                                    .label("close settings")
                                    .on_press(|s: &mut AppState| {
                                        s.panels.settings_open = false;
                                    }),
                            ),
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
                                button("open settings.json", ButtonVariant::Secondary, t)
                                    .key("open-settings-json")
                                    .on_press(|s: &mut AppState, tx: &mut rune::Tx| {
                                        s.panels.settings_open = false;
                                        super::editor_pane::open_settings(s, tx);
                                    }),
                            ),
                    )
                    .child(
                        toggle_row("hide connectors", settings.hide_evaluation, t)
                            .key("settings-hide-connectors")
                            .on_press(|s: &mut AppState| {
                                s.settings.hide_evaluation = !s.settings.hide_evaluation;
                                s.panels.settings_dirty = true;
                                s.rebuild_layout();
                            }),
                    )
                    .child(
                        toggle_row("group by type", settings.group_by_type, t)
                            .key("settings-group-by-type")
                            .on_press(|s: &mut AppState| {
                                s.settings.group_by_type = !s.settings.group_by_type;
                                s.panels.settings_dirty = true;
                                s.rebuild_layout();
                            }),
                    )
                    .child(section_heading("group layout", t))
                    .child({
                        let mut strip = super::widgets::segmented_control(
                            &[
                                ("lanes", settings.group_layout == GroupLayout::Lanes),
                                ("clusters", settings.group_layout == GroupLayout::Clusters),
                            ],
                            t,
                        )
                        .label("group layout");
                        if let Some(segment) = strip.children.get_mut(0) {
                            let previous = std::mem::replace(segment, el());
                            *segment = previous
                                .key("settings-group-lanes")
                                .label("lanes")
                                .on_press(|s: &mut AppState| {
                                    s.settings.group_layout = GroupLayout::Lanes;
                                    s.panels.settings_dirty = true;
                                    s.rebuild_layout();
                                });
                        }
                        if let Some(segment) = strip.children.get_mut(1) {
                            let previous = std::mem::replace(segment, el());
                            *segment = previous
                                .key("settings-group-clusters")
                                .label("clusters")
                                .on_press(|s: &mut AppState| {
                                    s.settings.group_layout = GroupLayout::Clusters;
                                    s.panels.settings_dirty = true;
                                    s.rebuild_layout();
                                });
                        }
                        strip
                    })
                    .child(divider(t))
                    .child(section_heading("agent command", t))
                    .child(
                        col()
                            .key("settings-agent-command")
                            .w_full()
                            .min_w(0.0)
                            .max_h(140.0)
                            .min_h(0.0)
                            .scroll(ScrollSpec::default())
                            .child(
                                text(agent)
                                    .font(type_::BODY.mono())
                                    .color(t.base.text)
                                    .w_full()
                                    .min_w(0.0)
                                    .wrap_anywhere(),
                            ),
                    )
                    .child(if let Some(error) = &settings.agent_error {
                        text(error.clone())
                            .font(type_::BODY)
                            .color(t.danger)
                            .w_full()
                            .min_w(0.0)
                            .wrap_anywhere()
                    } else {
                        el().h(0.0)
                    }),
            ),
    )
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
                    compact_button("✕", ButtonVariant::Icon, t)
                        .key(format!("agent-remove-{}", entry.id))
                        .label(format!("remove {}", entry.short))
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
                    .max_w_full()
                    .min_w(0.0)
                    .max_h_full()
                    .padding(16.0)
                    .gap(8.0)
                    .radius(10.0)
                    .fill(t.surface_overlay)
                    .border(1.0, t.border)
                    .box_shadow(t.shadow)
                    .child(
                        row()
                            .w_full()
                            .items_center()
                            .child(
                                text("ask agent")
                                    .font(t.text_title())
                                    .color(t.text)
                                    .role("heading")
                                    .grow(1.0),
                            )
                            .child(
                                text(format!("{} nodes", rows.len()))
                                    .font(type_::MONO_CAPTION)
                                    .color(t.accent),
                            ),
                    )
                    .child(divider(t))
                    .child(section_heading("selection", t))
                    .child(selected)
                    .child(section_heading("note", t))
                    .child(
                        text_input(&state.agent.note_edit.edit, type_::BODY)
                            .key("agent-note")
                            .label("agent note")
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
                    .child(section_heading("command", t))
                    .child(
                        col()
                            .key("agent-command-preview")
                            .w_full()
                            .min_w(0.0)
                            .max_h(110.0)
                            .min_h(0.0)
                            .scroll(ScrollSpec::default())
                            .child(
                                text(command)
                                    .font(type_::BODY.mono())
                                    .color(t.base.text_secondary)
                                    .w_full()
                                    .min_w(0.0)
                                    .wrap_anywhere(),
                            ),
                    )
                    .child(if let Some(blocker) = &blocker {
                        quiet_note(blocker, t.warn, t)
                    } else {
                        el().h(0.0)
                    })
                    .child(match &state.agent.spawn_error {
                        Some(error) if Some(error) != blocker.as_ref() => {
                            error_note(error, t)
                        }
                        _ => el().h(0.0),
                    })
                    .child(
                        row()
                            .w_full()
                            .gap(8.0)
                            .justify_end()
                            .child(
                                button("cancel", ButtonVariant::Ghost, t).on_press(
                                    |s: &mut AppState| {
                                        s.agent.composer_open = false;
                                    },
                                ),
                            )
                            .child({
                                let run = button(
                                    "run agent",
                                    if can_run {
                                        ButtonVariant::Primary
                                    } else {
                                        ButtonVariant::Secondary
                                    },
                                    t,
                                )
                                .aria_disabled(!can_run)
                                .aria_disabled_pressable(!can_run)
                                .opacity(if can_run { 1.0 } else { 0.55 });
                                run.on_press(move |s: &mut AppState| {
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
                                        s.agent.composer_context = Some(s.agent_composer_context());
                                        s.agent.spawn_error = Some(error);
                                    }
                                })
                            }),
                    ),
            ),
    )
}
