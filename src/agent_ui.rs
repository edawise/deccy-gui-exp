//! Pure helpers for the Stage C2 user-facing agent flow.
//!
//! This module deliberately has no UI-toolkit imports: row projection, command previews,
//! run validation, status labels and the quit-guard state machine are all testable
//! headlessly.

use std::collections::BTreeSet;

use crate::agent::AgentConfig;
use crate::model::Model;

/// One selected-node row shown in the agent composer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentNodeRow {
    pub id: String,
    pub short: String,
    pub title: String,
}

/// Project selected ids to real loaded nodes in stable store order.
///
/// Unknown or ghost ids are skipped, duplicates are removed, and only `model.order`
/// determines the resulting order.
pub fn composer_rows(model: &Model, ids: &[String]) -> Vec<AgentNodeRow> {
    let wanted: BTreeSet<&str> = ids.iter().map(String::as_str).collect();
    let mut seen: BTreeSet<&str> = BTreeSet::new();
    let mut rows = Vec::new();
    for id in &model.order {
        let id = id.as_str();
        if !wanted.contains(id) || !seen.insert(id) {
            continue;
        }
        let Some(node) = model.nodes.get(id) else {
            continue;
        };
        rows.push(AgentNodeRow {
            id: node.id.clone(),
            short: node.short.clone(),
            title: node.title.clone(),
        });
    }
    rows
}

/// Display a configured command argv with single spaces, keeping `{prompt}` literal.
pub fn command_preview(command: &[String]) -> String {
    command.join(" ")
}

/// Return the first reason the agent cannot start, or `None` when it may run.
pub fn run_blocker(
    selected: usize,
    note: &str,
    agent: Option<&AgentConfig>,
    agent_error: Option<&str>,
    agent_running: bool,
    action_running: bool,
) -> Option<String> {
    if selected == 0 {
        return Some("select at least one node to ask the agent".to_string());
    }
    if let Some(error) = agent_error {
        return Some(error.to_string());
    }
    let Some(config) = agent else {
        return Some(
            "no agent configured; add \"agent\": { \"command\": [\"...\"] } to .deccy/settings.json"
                .to_string(),
        );
    };
    if let Err(error) = config.validate() {
        return Some(error);
    }
    if note.trim().is_empty() {
        return Some("write a note for the agent".to_string());
    }
    if agent_running {
        return Some("an agent is already running; wait for it to finish or cancel it".to_string());
    }
    if action_running {
        return Some(
            "a deccy action is running; wait for it to finish before starting an agent".to_string(),
        );
    }
    None
}

/// Lifecycle status of the current or last agent run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AgentStatus {
    Running,
    Exited { code: Option<i32>, cancelled: bool },
}

impl AgentStatus {
    pub fn is_running(&self) -> bool {
        matches!(self, AgentStatus::Running)
    }

    pub fn label(&self) -> String {
        match self {
            AgentStatus::Running => "running".to_string(),
            AgentStatus::Exited {
                cancelled: true, ..
            } => "cancelled".to_string(),
            AgentStatus::Exited {
                code: Some(0),
                cancelled: false,
            } => "exit 0".to_string(),
            AgentStatus::Exited {
                code: Some(code),
                cancelled: false,
            } => format!("exit {code} (failed)"),
            AgentStatus::Exited {
                code: None,
                cancelled: false,
            } => "signal".to_string(),
        }
    }
}

/// The status-bar warning shown on the first quit while an agent runs.
pub const AGENT_QUIT_NOTICE: &str = "agent running — ⌘q again to quit";

/// Whether a toast is the agent quit warning (so a start/exit clears only it).
pub fn is_agent_quit_notice(text: &str) -> bool {
    text.starts_with("agent running")
}

/// What a `⌘q` press should do given editor and agent state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QuitDecision {
    Warn,
    Quit,
    KillAndQuit,
}

/// Decide whether quit warns, quits immediately, or terminates a running agent first.
pub fn quit_decision(
    editor_dirty: bool,
    editor_warned: bool,
    agent_running: bool,
    agent_quit_armed: bool,
) -> QuitDecision {
    if editor_dirty && !editor_warned {
        QuitDecision::Warn
    } else if agent_running && !agent_quit_armed {
        QuitDecision::Warn
    } else if agent_running && agent_quit_armed {
        QuitDecision::KillAndQuit
    } else {
        QuitDecision::Quit
    }
}
