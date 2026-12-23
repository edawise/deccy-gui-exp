//! The persistent, collapsible history panel and its status strip.
//!
//! Everything here is a projection of [`crate::app_state::AppState`] and the
//! pure history state in [`crate::history_view`]; presses mutate AppState and
//! kick the background jobs in `crate::background`.

use std::collections::BTreeMap;

use rune::tok::type_;
use rune::{col, row, text, text_input, El, ScrollSpec};

use crate::app_state::AppState;
use crate::history::RevisionId;
use crate::history::{ChangeKind};
use crate::history_view::{short, HistoryListing, HistoryScope, RangeCoverage};

use super::theme::Theme;
use super::widgets::{divider, toolbar_button};

fn revision_text(revision: &RevisionId) -> String {
    match revision {
        RevisionId::Commit(id) => id.clone(),
        RevisionId::WorkingTree => "working tree".to_string(),
    }
}

fn kind_label(kind: ChangeKind) -> &'static str {
    match kind {
        ChangeKind::Added => "added",
        ChangeKind::Removed => "removed",
        ChangeKind::Changed => "changed",
    }
}

/// The persistent panel mounted in the left rail above the node list.
pub fn history_panel(state: &AppState, t: &Theme) -> El {
    let collapsed = state.history.is_collapsed();
    let listing = state.history.listing().clone();
    let selected_branches: Vec<String> = state
        .history
        .selected_branches()
        .into_iter()
        .map(str::to_string)
        .collect();
    let focus = state.history.focus();
    let scope = state.history.scope();
    let allows = state.history.allows_mutation();
    let follows = state.history.follows();
    let dag = state.history.dag();
    let breadcrumb = state.history.breadcrumb(&dag);
    let progress = state.history.range_progress(&dag);
    let coverage = state.history.range_coverage(&dag);
    let range_errors = state.history.range_errors();
    let shows_layers = state.history.shows_layers();
    let shows_origins = state.history.shows_origins();
    let branch_filter = state.history.branch_filter().to_string();
    let branch_picker = state.history.branch_picker_open();
    let affected_paths = state.history_paths();
    let versions = state.history_versions().cloned();
    let anchored = state
        .history
        .selection()
        .primary()
        .and_then(|branch| state.history.selection().cursor(branch))
        .and_then(|cursor| cursor.anchor())
        .is_some();

    let mut heads: BTreeMap<String, String> = BTreeMap::new();
    if let HistoryListing::Ready(rows) = &listing {
        for row in rows {
            heads
                .entry(row.branch.clone())
                .or_insert_with(|| row.revision.clone());
        }
    }
    for branch in &selected_branches {
        if let Some(cursor) = state.history.selection().cursor(branch) {
            heads
                .entry(branch.clone())
                .or_insert_with(|| cursor.head().to_string());
        }
    }
    let branches = state.history.filtered_branches();

    let header = row()
        .key("history-panel-header")
        .w_full()
        .items_center()
        .gap(6.0)
        .child(
            toolbar_button(if collapsed { "▸ history" } else { "▾ history" }, t)
                .key("history-collapse")
                .on_press(|s: &mut AppState| s.toggle_history_panel()),
        )
        .child(
            text("History")
                .key("history-title")
                .font(type_::MONO_CAPTION)
                .color(t.base.text_secondary),
        );

    let mut body = col().w_full().gap(4.0);
    let compact_empty = matches!(&listing, HistoryListing::Ready(rows) if rows.is_empty())
        && state.history.branches().is_empty();
    if compact_empty && !collapsed {
        let scope_text = match &scope {
            HistoryScope::WorkingTree => "scope: working tree · writable".to_string(),
            HistoryScope::Revision(revision) => {
                format!("scope: {} · read-only", revision_text(revision))
            }
        };
        body = body.child(
            row()
                .w_full()
                .items_center()
                .gap(4.0)
                .child(
                    text(scope_text)
                        .key("history-scope")
                        .font(type_::MONO_CAPTION)
                        .color(if allows { t.ok } else { t.warn })
                        .truncate()
                        .grow(1.0),
                )
                .child(
                    toolbar_button("working tree", t)
                        .key("history-working-tree")
                        .on_press(|s: &mut AppState| s.focus_history_working_tree()),
                ),
        );
        body = body.child(
            text("no revisions")
                .key("history-listing-empty")
                .font(type_::MONO_CAPTION)
                .color(t.base.text_secondary),
        );
    } else if !collapsed {
        let scope_text = match &scope {
            HistoryScope::WorkingTree => "scope: working tree · writable".to_string(),
            HistoryScope::Revision(revision) => {
                format!("scope: {} · read-only", revision_text(revision))
            }
        };
        body = body.child(
            text(scope_text)
                .key("history-scope")
                .font(type_::MONO_CAPTION)
                .color(if allows { t.ok } else { t.warn }),
        );
        body = body.child(
            text(breadcrumb)
                .key("history-breadcrumb")
                .font(type_::MONO_CAPTION)
                .color(t.base.text)
                .truncate(),
        );
        let range_text = match coverage {
            RangeCoverage::Final => "range: final".to_string(),
            RangeCoverage::Provisional => format!(
                "range: provisional {}/{}",
                progress.answered, progress.total
            ),
        };
        body = body.child(
            text(range_text)
                .key("history-range-status")
                .font(type_::MONO_CAPTION)
                .color(match coverage {
                    RangeCoverage::Final => t.ok,
                    RangeCoverage::Provisional => t.base.text_secondary,
                }),
        );
        for (index, (edge, message)) in range_errors.iter().enumerate() {
            body = body.child(
                text(format!(
                    "{} → {}: {message}",
                    short(&revision_text(edge.parent()), 8),
                    short(&revision_text(edge.child()), 8),
                ))
                .key(format!("history-layer-error-{index}"))
                .font(type_::MONO_CAPTION)
                .color(t.danger)
                .truncate(),
            );
        }
        body = body.child(
            toolbar_button("working tree", t)
                .key("history-working-tree")
                .on_press(|s: &mut AppState| s.focus_history_working_tree()),
        );
        body = body.child(
            row()
                .w_full()
                .items_center()
                .gap(4.0)
                .child(
                    toolbar_button("‹ change", t)
                        .key("history-previous")
                        .on_press(|s: &mut AppState| s.history_previous_change()),
                )
                .child(
                    toolbar_button("change ›", t)
                        .key("history-next")
                        .on_press(|s: &mut AppState| s.history_next_change()),
                )
                .child(
                    toolbar_button(
                        if anchored { "unpin anchor" } else { "pin anchor" },
                        t,
                    )
                    .key("history-anchor")
                    .on_press(|s: &mut AppState| s.toggle_history_anchor()),
                ),
        );
        body = body.child(
            row()
                .w_full()
                .items_center()
                .gap(4.0)
                .child(
                    toolbar_button(
                        if follows { "follow: on" } else { "follow: off" },
                        t,
                    )
                    .key("history-follow")
                    .on_press(|s: &mut AppState| s.toggle_history_follow()),
                )
                .child(
                    toolbar_button(
                        if shows_layers { "layers: on" } else { "layers: off" },
                        t,
                    )
                    .key("history-layers")
                    .on_press(|s: &mut AppState| s.toggle_history_layers()),
                )
                .child(
                    toolbar_button(
                        if shows_origins { "origins: on" } else { "origins: off" },
                        t,
                    )
                    .key("history-origins")
                    .on_press(|s: &mut AppState| s.toggle_history_origins()),
                ),
        );
        if branch_picker {
            body = body.child(
                text_input(&state.history_branch_edit.edit, type_::BODY)
                    .key("history-branch-filter")
                    .label("filter branches")
                    .single_line()
                    .h(26.0)
                    .w_full()
                    .px(8.0)
                    .radius(5.0)
                    .fill(t.base.bg)
                    .placeholder("filter branches…", t.base.text_secondary)
                    .color(t.base.text)
                    .on_edit(|s: &mut AppState| &mut s.history_branch_edit.edit)
                    .on_input_change(|s: &mut AppState, _| {
                        let text = s.history_branch_edit.text().to_string();
                        s.history.set_branch_filter(&text);
                    }),
            );
        }
        if !branch_filter.is_empty() {
            body = body.child(
                toolbar_button(&format!("filter: {branch_filter} ✕"), t)
                    .key("history-branch-filter-clear")
                    .on_press(|s: &mut AppState| s.clear_history_branch_filter()),
            );
        }
        if !allows {
            body = body.child(
                toolbar_button("back to working tree", t)
                    .key("history-back-to-working-tree")
                    .on_press(|s: &mut AppState| s.focus_history_working_tree()),
            );
        }
        for branch in branches.iter() {
            let head = heads.get(branch).cloned().unwrap_or_default();
            let selected = selected_branches.iter().any(|name| name == branch);
            let label = if head.is_empty() {
                format!("branch {branch}")
            } else {
                format!("branch {branch} @ {}", short(&head, 8))
            };
            let press_branch = branch.clone();
            let press_head = head.clone();
            body = body.child(
                toolbar_button(&label, t)
                    .key(format!("history-branch:{branch}"))
                    .fill(if selected { t.selection } else { t.raised })
                    .on_press(move |s: &mut AppState| {
                        if s.history.selection().is_selected(&press_branch) {
                            s.history_mut().set_primary(&press_branch);
                            s.apply_history_focus();
                        } else {
                            s.select_history_branch(&press_branch, &press_head);
                        }
                    }),
            );
        }
        if shows_layers && !affected_paths.is_empty() {
            body = body.child(
                text("changed paths")
                    .key("history-paths-title")
                    .font(type_::MONO_CAPTION)
                    .color(t.base.text_secondary),
            );
            for entry in affected_paths.iter() {
                let path = entry.path.clone();
                let label = format!(
                    "{} · {} · {}",
                    entry.path,
                    entry.node,
                    kind_label(entry.kind)
                );
                body = body.child(
                    toolbar_button(&label, t)
                        .key(format!("history-path:{}", entry.path))
                        .on_press(move |s: &mut AppState| s.select_history_path(&path)),
                );
            }
        }
        if let Some(rail) = &versions {
            body = body.child(divider(t));
            body = body.child(
                text(format!("versions · {}", rail.node))
                    .key("history-versions-title")
                    .font(type_::MONO_CAPTION)
                    .color(t.base.text_secondary)
                    .truncate(),
            );
            for (index, entry) in rail.entries.iter().enumerate() {
                let selected = rail.selected.contains(&index);
                let label = rail.entry_label(index).unwrap_or_else(|| {
                    let revision = revision_text(&entry.revision);
                    format!(
                        "{} · {} · {}",
                        entry.branch,
                        short(&revision, 8),
                        short(&entry.digest, 8)
                    )
                });
                body = body.child(
                    toolbar_button(&label, t)
                        .key(format!("history-version:{index}"))
                        .fill(if selected { t.selection } else { t.raised })
                        .on_press(move |s: &mut AppState| s.select_history_version(index)),
                );
                if shows_origins {
                    if let Some(origin) = rail.introduced_in(index) {
                        body = body.child(
                            text(origin)
                                .key(format!("history-version-origin-{index}"))
                                .font(type_::MONO_CAPTION)
                                .color(t.base.text_secondary),
                        );
                    }
                }
                if state.can_compare_history_version_with_focus(index) {
                    body = body.child(
                        toolbar_button("compare with focus", t)
                            .key(format!("history-version-compare:{index}"))
                            .on_press(move |s: &mut AppState| {
                                s.compare_history_version_with_focus(index)
                            }),
                    );
                }
            }
            if rail.entries.len() >= 2 {
                body = body.child(
                    toolbar_button("compare first two", t)
                        .key("history-compare-versions")
                        .on_press(|s: &mut AppState| s.compare_history_versions(0, 1)),
                );
            }
        }
        match &listing {
            HistoryListing::Idle => {
                body = body.child(
                    text("no history listed yet")
                        .font(type_::MONO_CAPTION)
                        .color(t.base.text_secondary),
                );
            }
            HistoryListing::Loading => {
                body = body.child(
                    text("listing revisions…")
                        .key("history-listing-pending")
                        .font(type_::MONO_CAPTION)
                        .color(t.base.text_secondary),
                );
            }
            HistoryListing::Failed(error) => {
                body = body.child(
                    text(error.clone())
                        .key("history-listing-error")
                        .font(type_::MONO_CAPTION)
                        .color(t.danger)
                        .truncate(),
                );
            }
            HistoryListing::Ready(rows) => {
                if rows.is_empty() {
                    body = body.child(
                        text("no revisions")
                            .font(type_::MONO_CAPTION)
                            .color(t.base.text_secondary),
                    );
                }
                for row in rows {
                    let revision = row.revision.clone();
                    let branch = row.branch.clone();
                    let head = heads
                        .get(&branch)
                        .cloned()
                        .unwrap_or_else(|| revision.clone());
                    let focused = match &focus {
                        RevisionId::Commit(id) => id == &row.revision,
                        RevisionId::WorkingTree => false,
                    };
                    let label = format!("{} · {}", short(&revision, 8), row.summary);
                    let press_revision = revision.clone();
                    let press_branch = branch.clone();
                    body = body.child(
                        toolbar_button(&label, t)
                            .key(format!("history-row:{revision}"))
                            .fill(if focused { t.selection } else { t.base.bg })
                            .on_press(move |s: &mut AppState| {
                                if !s.history.selection().is_selected(&press_branch) {
                                    s.select_history_branch(&press_branch, &head);
                                }
                                s.focus_history_revision(&press_branch, &press_revision);
                            }),
                    );
                }
            }
        }
    }

    let body_cap = if compact_empty { 120.0 } else { 560.0 };
    let listing_pending = matches!(listing, HistoryListing::Loading)
        && state
            .model
            .as_ref()
            .is_some_and(|model| model.vcs != deccy::vcs::Backend::None);
    let mut body_pane = col()
        .w_full()
        .max_h(body_cap)
        .scroll(ScrollSpec::default())
        .child(body);
    if listing_pending {
        // Keep the panel height stable while the async listing is in flight so
        // the rail below does not jump when a fast repository answers.
        body_pane = body_pane.min_h(body_cap);
    }
    col()
        .key("history-panel")
        .w_full()
        .gap(6.0)
        .padding(8.0)
        .fill(t.base.card)
        .child(header)
        .child(body_pane)
}

/// The always-visible history summary in the status bar.
pub fn history_strip(state: &AppState, t: &Theme) -> El {
    let scope = state.history.scope();
    let text_value = match &scope {
        HistoryScope::WorkingTree => "history · working tree".to_string(),
        HistoryScope::Revision(revision) => {
            format!("history · {} · read-only", revision_text(revision))
        }
    };
    row()
        .key("history-strip")
        .items_center()
        .gap(4.0)
        .child(
            text(text_value)
                .key("history-strip-label")
                .font(type_::MONO_CAPTION)
                .color(if scope.is_working_tree() {
                    t.base.text_secondary
                } else {
                    t.warn
                }),
        )
}
