//! Global shortcuts and quit consent.
//!
//! Keys reach `AppSpec::on_key` only when the focused control did not handle
//! them, so a focused search field keeps every printable key and only passes
//! up chords it does not use. Single-letter shortcuts therefore check
//! `Tx::text_focused` before acting.

use rune::{Key, KeyEvent, QuitResponse, Tx};

use crate::actions::Action;
use crate::agent_ui;
use crate::app_state::AppState;

/// `AppSpec::on_key`: the shell's global shortcuts.
pub fn on_key(state: &mut AppState, event: &KeyEvent, tx: &mut Tx) -> bool {
    // `Ctrl+`` toggles the terminal drawer from every mode, including while
    // the terminal itself has focus (its own handler passes this chord up).
    if event.mods.ctrl {
        if let Key::Text(value) = &event.key {
            if value == "`" {
                super::terminal_view::toggle(state, tx);
                return true;
            }
        }
    }
    if state.editor.open {
        if event.is_command('s') {
            super::editor_pane::save(state, tx);
            return true;
        }
        if event.mods.alt {
            if let Key::Text(value) = &event.key {
                if value.eq_ignore_ascii_case("z") {
                    super::editor_pane::toggle_wrap(state);
                    return true;
                }
            }
        }
    }
    // The centre text-diff viewer owns alt+z while it is the top layer.
    if state.active_text().is_some() && event.mods.alt {
        if let Key::Text(value) = &event.key {
            if value.eq_ignore_ascii_case("z") {
                if state.diff.open {
                    if let Some(view) = state.diff.text.as_mut() {
                        view.wrap = !view.wrap;
                    }
                } else if let Some(view) = state
                    .history_lens
                    .as_mut()
                    .and_then(|lens| lens.text.as_mut())
                {
                    view.wrap = !view.wrap;
                }
                return true;
            }
        }
    }
    if event.is_command('c') && !tx.text_focused() {
        copy_selected(state, tx);
        return true;
    }
    if event.is_command(',') {
        state.panels.settings_open = !state.panels.settings_open;
        return true;
    }
    match &event.key {
        Key::Escape => escape(state, tx),
        Key::Up => {
            move_selection(state, -1);
            true
        }
        Key::Down => {
            move_selection(state, 1);
            true
        }
        Key::Enter => {
            centre_selected(state);
            true
        }
        Key::Text(text) if !tx.text_focused() => {
            let plain = !event.mods.ctrl
                && !event.mods.alt
                && !event.mods.cmd
                && !event.mods.shift;
            match text.as_str() {
            "/" => {
                tx.focus("search", true);
                true
            }
            "j" => {
                move_selection(state, 1);
                true
            }
            "k" => {
                move_selection(state, -1);
                true
            }
            "r" => {
                state.request_reload();
                true
            }
            "v" => {
                crate::background::start_action(state, Action::Validate);
                true
            }
            "f" => {
                fit_graph(state);
                true
            }
            "d" => {
                state.toggle_diff();
                true
            }
            "c" => {
                state.toggle_conflict_mode();
                true
            }
            "l" if plain => {
                state.toggle_history_layers();
                true
            }
            "o" if plain => {
                state.toggle_history_origins();
                true
            }
            "b" if plain => {
                state.toggle_history_branch_picker();
                if state.history.branch_picker_open() {
                    tx.focus("history-branch-filter", true);
                } else if tx.text_focused() {
                    tx.blur();
                }
                true
            }
            "[" if plain => {
                state.history_previous_change();
                true
            }
            "]" if plain => {
                state.history_next_change();
                true
            }
            _ => false,
            }
        }
        _ => false,
    }
}

/// Escape priority: menus, then search, then selection. Modals and the agent
/// composer have their own `modal`/`on_escape` dismissal.
fn escape(state: &mut AppState, tx: &mut Tx) -> bool {
    // An in-flight marquee never survives an escape.
    state.graph.marquee = None;
    // The built-in editor is the first Escape layer: it closes when clean and
    // arms/confirms the discard warning when dirty.
    if state.editor.open {
        super::editor_pane::escape(state, tx);
        return true;
    }
    // The centre text-diff viewer closes before the conflict workspace, which
    // closes before the rest of the Escape layers.
    if state.active_text().is_some() {
        state.close_active_text();
        return true;
    }
    if state.panels.conflict_mode
        && (state.conflicts.document.is_some() || state.conflicts.selected.is_some())
    {
        state.conflicts.selected = None;
        state.conflicts.document = None;
        state.conflicts.load_error = None;
        state.conflicts.region_choices.clear();
        state.conflicts.generation += 1;
        return true;
    }
    if state.panels.context_menu.is_some() || state.panels.claim_menu.is_some() {
        state.panels.context_menu = None;
        state.panels.claim_menu = None;
        return true;
    }
    if state.panels.actions_open || state.panels.filters_open {
        state.panels.actions_open = false;
        state.panels.filters_open = false;
        return true;
    }
    if state.history.branch_picker_open() {
        state.history.close_branch_picker();
        if tx.text_focused() {
            tx.blur();
        }
        return true;
    }
    if !state.panels.search.is_empty() || tx.text_focused() {
        state.panels.search.clear();
        state.panels.search_edit.clear();
        tx.blur();
        return true;
    }
    if state.selection.primary().is_some() {
        state.selection.clear();
        state.graph.focused = None;
        return true;
    }
    false
}

/// Walk the visible store order, wrapping, and select the new node.
pub fn move_selection(state: &mut AppState, delta: isize) {
    let order = super::visible_ids(state);
    if order.is_empty() {
        return;
    }
    let index = state
        .selection
        .primary()
        .and_then(|id| order.iter().position(|candidate| candidate == id));
    let next = match index {
        Some(index) => (index as isize + delta).rem_euclid(order.len() as isize) as usize,
        None if delta < 0 => order.len() - 1,
        None => 0,
    };
    let id = order[next].clone();
    state.selection.select_only(&id, &order);
    state.graph.focused = Some(id);
    state.refresh_rationale_cache();
}

/// Search field Return: select the next matching node.
pub fn select_next_match(state: &mut AppState, delta: isize) {
    move_selection(state, delta);
}

/// `f`: fit the graph. The pane recomputes the fitted viewport from the
/// current layout and pane size; wheel and drag interactions pin the viewport
/// and clear this mode.
pub fn fit_graph(state: &mut AppState) {
    state.graph.fit_mode = true;
}

/// `Enter`: bring the selected card into the middle of the pane at the
/// current zoom (measured pane size, once the canvas has laid out).
pub fn centre_selected(state: &mut AppState) {
    let Some(id) = state.selection.primary().map(str::to_string) else {
        return;
    };
    state.graph.focused = Some(id.clone());
    let Some(layout) = &state.layout else {
        return;
    };
    let Some(card) = layout.cards.iter().find(|card| card.id == id) else {
        return;
    };
    let Some(pane) = state.graph.pane_size else {
        state.panels.toast = Some("centred on selection".to_string());
        return;
    };
    let viewport = if state.graph.fit_mode {
        crate::graph::Viewport::fit(&layout.bounds, pane, &layout.zoom_to_fit)
    } else {
        crate::graph::Viewport {
            pan: state.graph.pan,
            zoom: state.graph.zoom,
        }
    };
    let centred = viewport.centred_on(&card.rect, pane);
    state.graph.zoom = centred.zoom;
    state.graph.pan = centred.pan;
    state.graph.fit_mode = false;
    state.panels.toast = Some("centred on selection".to_string());
}

/// `reset`: drop manual card positions, rebuild the automatic layout and
/// refit (the legacy reset-layout button's behaviour).
///
/// Search, selection, filters, rail widths and the drawer keep their state:
/// they are the user's own configuration, not layout artefacts a reset should
/// discard.
pub fn reset_view(state: &mut AppState) {
    // Manual card centres are a drag artefact, not part of the layout: drop them
    // so the automatic arrangement comes back.
    state.graph.positions.clear();
    state.graph.marquee = None;
    state.graph.fit_mode = true;
    state.rebuild_layout();
    state.panels.toast = Some("view reset".to_string());
}

/// Copy the selected node's full id and show the toast.
pub fn copy_selected(state: &mut AppState, tx: &mut Tx) {
    let Some(id) = state.selection.primary().map(str::to_string) else {
        return;
    };
    tx.copy(id.clone());
    let toast = state
        .active_model()
        .map(|model| crate::actions::copy_toast(model, &id))
        .unwrap_or_else(|| format!("copied {}", &id.chars().take(8).collect::<String>()));
    state.panels.toast = Some(toast);
    state.toast_due = Some(tx.clock() + 2.0);
    tx.wake_after(std::time::Duration::from_secs(2));
}

/// `App::on_quit_request`: warn once while an agent runs, then stop it and quit.
pub fn on_quit_request(state: &mut AppState, tx: &mut Tx) -> QuitResponse {
    // A dirty editor always gets its own warning first, even when an agent
    // quit warning is already armed.
    if state.editor.open && state.editor.dirty && !state.editor.warn {
        state.editor.warn = true;
        state.panels.toast = Some(crate::editor_state::UNSAVED_QUIT_NOTICE.to_string());
        tx.instant();
        return QuitResponse::Defer;
    }
    let decision =
        agent_ui::quit_decision(false, false, state.agent.running, state.agent.quit_armed);
    match decision {
        agent_ui::QuitDecision::Warn => {
            state.agent.quit_armed = true;
            state.panels.toast = Some(if state.agent.running {
                // The Agent tab carries the "quit again to cancel it" hint; the
                // status bar keeps the documented one-line warning.
                agent_ui::AGENT_QUIT_NOTICE.to_string()
            } else {
                "unsaved changes: quit again to discard and quit".to_string()
            });
            tx.instant();
            QuitResponse::Defer
        }
        agent_ui::QuitDecision::KillAndQuit => {
            super::agent_view::cancel(state);
            state.agent.running = false;
            state.agent.quit_armed = false;
            QuitResponse::Quit
        }
        agent_ui::QuitDecision::Quit => QuitResponse::Quit,
    }
}
