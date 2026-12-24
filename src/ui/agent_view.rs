//! Agent drawer tab and the `run agent` lifecycle.
//!
//! The process itself is [`crate::agent_run::AgentSession`]; this module
//! validates the composer, spawns it, and renders the streaming log. Events
//! are drained by `background::poll`, never here.

use rune::tok::type_;
use rune::{col, row, text, El, ScrollSpec};

use crate::agent;
use crate::agent_run::{AgentLog, AgentSession};
use crate::agent_ui::{self, AgentStatus};
use crate::app_state::{AppState, DrawerTab};

use super::theme::Theme;
use super::widgets::{button, section_heading, ButtonVariant};

/// Validate the composer and start the agent process.
///
/// Every refusal (missing selection, bad note, unconfigured agent, spawn
/// failure) is returned as a message; the composer stays open and keeps its
/// draft.
pub(crate) fn start(state: &mut AppState) -> Result<(), String> {
    if !state.can_mutate() {
        return Err(
            "the history overlay is showing a revision — return to the working tree first".to_string(),
        );
    }
    let order = super::selectable_order(state);
    let ids = state.selection.ids_in_order(&order);
    let config = state.settings.agent.clone();
    let blocker = agent_ui::run_blocker(
        ids.len(),
        &state.agent.note,
        config.as_ref(),
        state.settings.agent_error.as_deref(),
        state.agent.running || state.agent.starting,
        state.running.is_some(),
    );
    if let Some(blocker) = blocker {
        return Err(blocker);
    }
    let Some(config) = config else {
        return Err("no agent configured".to_string());
    };
    let Some(model) = state.model.as_ref() else {
        return Err("no store loaded".to_string());
    };
    let prompt = agent::build_prompt(model, &ids, &state.agent.note)?;
    let invocation = config.invocation(&prompt)?;
    let command = agent_ui::command_preview(&config.command);

    // Spawning a process can block briefly (fork/exec, slow filesystems), so it
    // runs on Rune's worker pool when one is available; `poll` adopts the
    // session. Headless unit states without a waker take the synchronous path.
    state.agent.composer_context = Some(state.agent_composer_context());
    if state.waker.is_some() {
        state.agent.starting = true;
        let root = state.root.clone();
        let argv = invocation.argv.clone();
        let stdin = invocation.stdin.clone();
        state
            .agent_start_latest
            .request((), move |()| crate::background::AgentStartResult {
                command,
                session: AgentSession::spawn(&root, &argv, stdin),
            });
        return Ok(());
    }

    let session = AgentSession::spawn(&state.root, &invocation.argv, invocation.stdin)?;

    state.agent.session = Some(session);
    state.agent.running = true;
    state.agent.starting = false;
    state.agent.status = Some(AgentStatus::Running);
    state.agent.log = AgentLog::new();
    state.agent.command = Some(command);
    state.agent.spawn_error = None;
    state.agent.composer_context = None;
    state.agent.quit_armed = false;
    crate::background::clear_agent_quit_notice(state);
    state.agent.composer_open = false;
    state.panels.drawer_open = true;
    state.panels.drawer_tab = DrawerTab::Agent;
    Ok(())
}

/// Request cancellation of the running process tree; the status stays
/// `running` until the exit event arrives.
pub(crate) fn cancel(state: &mut AppState) {
    if let Some(session) = &state.agent.session {
        session.cancel();
    }
}

/// The Agent tab: status header, last command, cancel control and log.
pub(crate) fn agent_tab(state: &AppState, t: &Theme) -> El {
    let status = state
        .agent
        .status
        .map(|status| status.label())
        .unwrap_or_else(|| "idle".to_string());
    let mono = type_::BODY.mono();

    let running = state.agent.status.is_some_and(|status| status.is_running());
    let mut header = row()
        .w_full()
        .items_center()
        .gap(8.0)
        .child(section_heading("agent", t))
        .child(text(status).font(type_::MONO_CAPTION).color(if running {
            t.warn
        } else {
            t.base.text_secondary
        }))
        .child(el_grow());
    if state.agent.status.is_some() {
        // Kept after the exit too (muted by the status badge) so the control
        // key is stable for tooling; it only acts while a process is alive.
        header = header.child(
            button("cancel", ButtonVariant::Danger, t)
                .key("agent-cancel")
                .label("cancel agent")
                .on_press(|s: &mut AppState, _tx: &mut rune::Tx| cancel(s)),
        );
    }
    header = header.child(
        button("ask agent…", ButtonVariant::Secondary, t).on_press(|s: &mut AppState| {
            s.agent.composer_open = true;
            s.panels.drawer_open = true;
            s.panels.drawer_tab = DrawerTab::Agent;
        }),
    );

    let mut body = col().w_full().h_full().gap(6.0).child(header);
    if let Some(command) = &state.agent.command {
        body = body.child(
            text(command.clone())
                .font(mono)
                .color(t.base.text_secondary)
                .w_full(),
        );
    }
    if state.agent.log.is_truncated() {
        body = body.child(
            text("truncated: older agent output was dropped")
                .font(type_::MONO_CAPTION)
                .color(t.warn),
        );
    }
    body = body.child(
        col()
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .padding(6.0)
            .radius(5.0)
            .fill(t.canvas)
            .scroll(ScrollSpec { stick_bottom: true })
            .child(if state.agent.log.text().is_empty() {
                text(if state.agent.status.is_some() {
                    "no agent output yet"
                } else {
                    "no agent run yet"
                })
                .font(mono)
                .color(t.base.text_secondary)
            } else {
                text(state.agent.log.text())
                    .font(mono)
                    .color(t.base.text)
                    .selectable(true)
            }),
    );
    if state.agent.quit_armed {
        body = body.child(
            text("quit armed: press quit again to cancel the agent and quit")
                .font(type_::MONO_CAPTION)
                .color(t.warn),
        );
    }
    body
}

fn el_grow() -> El {
    rune::el().grow(1.0)
}
