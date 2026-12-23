//! The history overlay: shared VCS revision graph, branch heads, pinned
//! working-tree row and per-selected-branch replay sliders.

use std::borrow::Cow;

use rune::tok::type_;
use rune::{col, el, row, text, Drag, El, Phase, ScrollSpec, Tx};

use crate::app_state::AppState;
use crate::history::RevisionId;
use crate::history_view::HistoryListing;
use crate::replay::BranchHead;
use crate::revisions::HistoryEntry;

use super::theme::Theme;
use super::vcs_graph::{self, ROW_H};
use super::widgets::toolbar_button;

const WORKTREE_ROW_H: f32 = ROW_H;
const HANDLE_SIZE: f32 = 12.0;
const BASE_MARKER_SIZE: f32 = 10.0;

fn short8(text: &str) -> String {
    text.chars().take(8).collect()
}

/// The label prefix shown on a row: jj shows the change id, git the commit id.
fn row_label_short(entry: &HistoryEntry) -> String {
    short8(entry.change_id.as_deref().unwrap_or(&entry.revision))
}

fn is_jj(state: &AppState) -> bool {
    matches!(
        state.model.as_ref().map(|model| model.vcs),
        Some(deccy::vcs::Backend::Jj)
    )
}

/// Whether the focus/highlight for `entry`'s row matches `focus`.
fn row_matches_focus(entry: &HistoryEntry, focus: &RevisionId, jj: bool) -> bool {
    match focus {
        RevisionId::Commit(id) => *id == entry.revision,
        RevisionId::WorkingTree => jj && entry.working_copy,
    }
}

/// The row index a replay revision maps to: jj's working-copy `@` row is the
/// working-tree position, while the commit rows use the revision index map.
fn revision_index(
    state: &AppState,
    revision: &RevisionId,
    jj: bool,
) -> Option<usize> {
    match revision {
        RevisionId::Commit(id) => state.history_row_index.get(id).copied(),
        RevisionId::WorkingTree => {
            if jj {
                Some(state.history_working_copy_index.unwrap_or(0))
            } else {
                None
            }
        }
    }
}

/// Vertical centre in `vcs-graph` local points. Git's working tree is the
/// pinned row at the top; jj's working tree maps to the `@` commit row.
fn revision_graph_y(
    state: &AppState,
    revision: &RevisionId,
    scroll_y: f32,
    jj: bool,
) -> Option<f32> {
    let top_offset = if jj { 0.0 } else { WORKTREE_ROW_H };
    match revision {
        RevisionId::WorkingTree if !jj => Some(WORKTREE_ROW_H * 0.5),
        _ => {
            let index = revision_index(state, revision, jj)?;
            Some(top_offset + index as f32 * ROW_H + ROW_H * 0.5 - scroll_y)
        }
    }
}

fn lane_for_track(
    state: &AppState,
    track: &crate::replay::BranchTrack,
) -> usize {
    let index = state
        .history_row_index
        .get(&track.head)
        .copied()
        .or_else(|| state.history_row_index.get(&track.base).copied())
        .or_else(|| match &track.focus {
            RevisionId::Commit(id) => state.history_row_index.get(id).copied(),
            RevisionId::WorkingTree => None,
        });
    index
        .and_then(|index| state.history_graph.rows.get(index))
        .map(|row| row.dot_lane)
        .unwrap_or(0)
}

fn commit_row(state: &AppState, index: usize, lane_count: usize, jj: bool, t: &Theme) -> El {
    let row_key = state
        .history_row_keys
        .get(index)
        .cloned()
        .unwrap_or_else(|| format!("vcs-row-{index}"));
    let gutter_key = state
        .history_gutter_keys
        .get(index)
        .cloned()
        .unwrap_or_else(|| format!("vcs-gutter-{index}"));
    let Some(entry) = state.history_entries.get(index) else {
        return el().key(row_key).h(ROW_H);
    };
    let short = row_label_short(entry);
    let row_graph = state.history_graph.rows.get(index);
    let gutter_width = vcs_graph::gutter_width(lane_count);

    let any_focus = state.replay.merge_order().iter().any(|track| {
        row_matches_focus(entry, &track.focus, jj)
    });
    let selected_focus = state.replay.primary_track().is_some_and(|track| {
        row_matches_focus(entry, &track.focus, jj)
    });
    let fill = if selected_focus {
        t.accent_selected
    } else if any_focus {
        t.hover
    } else {
        rune::Color::TRANSPARENT
    };

    let description = if entry.description.is_empty() {
        "(no description)".to_string()
    } else {
        entry.description.clone()
    };
    let label = format!("{short} {description}");

    let revision2 = entry.revision.clone();
    let working_copy_row = jj && entry.working_copy;
    let mut row_el = row()
        .key(row_key)
        .w_full()
        .h(ROW_H)
        .min_w(0.0)
        .items_center()
        .gap(6.0)
        .fill(fill)
        .on_press({
            let revision = entry.revision.clone();
            move |s: &mut AppState, _tx: &mut Tx| {
                if working_copy_row {
                    s.click_replay_worktree_row();
                } else {
                    s.click_replay_row(&revision);
                }
            }
        })
        .on_secondary_press(move |s: &mut AppState, _press, _tx: &mut Tx| {
            s.set_replay_base_at(&revision2);
        })
        .child(
            el().key(gutter_key)
                .w(gutter_width)
                .h(ROW_H)
                .shape(row_graph
                    .map(|row| vcs_graph::row_gutter_shape(row, lane_count, ROW_H, t))
                    .unwrap_or_default()),
        )
        .child(
            text(label)
                .font(type_::MONO_CAPTION)
                .color(t.base.text)
                .truncate()
                .min_w(0.0)
                .grow(1.0),
        );

    // Branch heads live on the row of the commit they point at.
    for head in state
        .history_heads
        .iter()
        .filter(|head: &&BranchHead| head.revision == entry.revision)
    {
        let branch = head.branch.clone();
        let selected = state.replay.is_selected(&branch);
        let primary = state.replay.primary() == Some(branch.as_str());
        let color = if primary {
            t.accent
        } else if selected {
            t.ok
        } else {
            t.base.text_secondary
        };
        let fill_color = if primary {
            t.accent.alpha(0.24)
        } else if selected {
            t.accent_selected
        } else {
            rune::Color::TRANSPARENT
        };
        row_el = row_el.child(
            el().key(format!("vcs-branch-{branch}"))
                .h(16.0)
                .px(4.0)
                .items_center()
                .radius(3.0)
                .fill(fill_color)
                .cursor(rune::Cursor::Pointer)
                .on_press(move |s: &mut AppState, _tx: &mut Tx| {
                    s.press_replay_branch(&branch);
                })
                .child(
                    text(head.branch.clone())
                        .font(type_::MONO_CAPTION)
                        .color(color),
                ),
        );
    }
    row_el
}

fn worktree_row(state: &AppState, lane_count: usize, t: &Theme) -> El {
    let fill = state
        .replay
        .primary_track()
        .is_some_and(|track| track.is_working_tree_focus())
        .then_some(t.accent_selected)
        .unwrap_or(rune::Color::TRANSPARENT);
    row()
        .key("vcs-worktree-row")
        .w_full()
        .h(WORKTREE_ROW_H)
        .min_w(0.0)
        .items_center()
        .gap(6.0)
        .fill(fill)
        .on_press(|s: &mut AppState, _tx: &mut Tx| {
            s.click_replay_worktree_row();
        })
        .child(
            el().key("vcs-gutter-worktree")
                .w(vcs_graph::gutter_width(lane_count))
                .h(WORKTREE_ROW_H)
                .shape(vcs_graph::worktree_gutter_shape(WORKTREE_ROW_H, t)),
        )
        .child(
            text("working tree")
                .font(type_::MONO_CAPTION)
                .color(t.base.text)
                .truncate()
                .min_w(0.0)
                .grow(1.0),
        )
}

fn handle_drag(state: &mut AppState, drag: &mut Drag, branch: &str, _tx: &mut Tx) {
    let jj = is_jj(state);
    let scroll_y = state.history_scroll_y;
    match drag.phase {
        Phase::Down => {
            let start_y = state
                .replay
                .track(branch)
                .and_then(|track| {
                    revision_graph_y(state, &track.focus, scroll_y, jj)
                })
                .unwrap_or(WORKTREE_ROW_H * 0.5);
            drag.set_data_xy([start_y, scroll_y]);
        }
        Phase::Move | Phase::Up => {
            let data = drag.data_xy();
            let start_y = data[0];
            let stored_scroll = data[1];
            let pointer_y = start_y + drag.dy;
            let mut best: Option<(f32, RevisionId)> = None;
            let current_focus;
            {
                let Some(track) = state.replay.track(branch) else {
                    return;
                };
                current_focus = track.focus.clone();
                for position in &track.positions {
                    if let Some(y) =
                        revision_graph_y(state, position, stored_scroll, jj)
                    {
                        let delta = (y - pointer_y).abs();
                        if best.as_ref().is_none_or(|(current, _)| delta < *current) {
                            best = Some((delta, position.clone()));
                        }
                    }
                }
            }
            if let Some((_, target)) = best {
                if target != current_focus && state.replay.set_focus(branch, target) {
                    state.replay_changed();
                }
            }
        }
    }
}

/// Clamp a marker's top inside the scroll viewport and return whether its row
/// intersects the viewport (fully scrolled-out markers are transparent).
fn clamp_marker_top(center: f32, size: f32, viewport_h: f32) -> (f32, f32) {
    let vh = viewport_h.max(0.0);
    if vh <= 0.5 {
        return (0.0, 0.0);
    }
    let raw_top = center - size * 0.5;
    let visible = raw_top + size > 0.0 && raw_top < vh;
    let max_top = (vh - size).max(0.0);
    let top = raw_top.clamp(0.0, max_top);
    (top, if visible { 1.0 } else { 0.0 })
}

fn marker_center_local(index: usize, scroll_y: f32) -> f32 {
    index as f32 * ROW_H + ROW_H * 0.5 - scroll_y
}

fn replay_layer(state: &AppState, t: &Theme) -> El {
    let jj = is_jj(state);
    let top_offset = if jj { 0.0 } else { WORKTREE_ROW_H };
    let scroll_y = state.history_scroll_y;
    let viewport_h = state.history_scroll_viewport_h.max(0.0);
    let max_y = (top_offset + viewport_h).max(1.0);
    let row_index = state.history_row_index.as_ref();

    let mut layer = el().absolute(0.0, 0.0).w_full().h_full();
    let mut scroll_layer = el()
        .pin(Some(0.0), Some(top_offset), Some(0.0), Some(0.0))
        .clip_rounded(0.0);

    for track in state.replay.merge_order() {
        let lane = lane_for_track(state, track);
        let color = vcs_graph::lane_color(lane, t);
        let x = vcs_graph::lane_x(lane);
        let pinned_worktree_focus =
            !jj && matches!(track.focus, RevisionId::WorkingTree);
        let focus_y = revision_graph_y(state, &track.focus, scroll_y, jj)
            .unwrap_or(WORKTREE_ROW_H * 0.5);
        let base_index = row_index.get(&track.base).copied();
        let base_y = match base_index {
            Some(index) => {
                top_offset + index as f32 * ROW_H + ROW_H * 0.5 - scroll_y
            }
            None => focus_y,
        };

        // Track segment: clip to the visible graph body so long histories
        // never paint a track past the overlay (or over the worktree row).
        let (lo, hi) = if base_y <= focus_y {
            (base_y, focus_y)
        } else {
            (focus_y, base_y)
        };
        let min_track_y = if pinned_worktree_focus {
            0.0
        } else {
            top_offset
        };
        let visible_top = lo.max(min_track_y);
        let visible_bottom = hi.min(max_y);
        let (track_top, track_height) = if visible_bottom > visible_top {
            (visible_top, (visible_bottom - visible_top).max(2.0))
        } else {
            let anchor = lo.clamp(min_track_y, (max_y - 2.0).max(min_track_y));
            (anchor, 2.0)
        };
        let track_top = track_top.min((max_y - track_height).max(0.0));
        layer = layer.child(
            el().key(format!("replay-track-{}", track.branch))
                .absolute((x - 1.0).max(0.0), track_top)
                .w(2.0)
                .h(track_height)
                .radius(1.0)
                .fill(color.alpha(0.55)),
        );

        // Base marker (always a commit row in the scroll viewport).
        if let Some(index) = base_index {
            let local_center = marker_center_local(index, scroll_y);
            let (top, opacity) =
                clamp_marker_top(local_center, BASE_MARKER_SIZE, viewport_h);
            scroll_layer = scroll_layer.child(
                el().key(format!("replay-base-{}", track.branch))
                    .absolute((x - BASE_MARKER_SIZE * 0.5).max(0.0), top)
                    .size(BASE_MARKER_SIZE, BASE_MARKER_SIZE)
                    .radius(BASE_MARKER_SIZE * 0.5)
                    .opacity(opacity)
                    .fill(t.base.card)
                    .border(1.5, color),
            );
        } else {
            // Undescribed base: keep the key in the visible viewport corner.
            scroll_layer = scroll_layer.child(
                el().key(format!("replay-base-{}", track.branch))
                    .absolute((x - BASE_MARKER_SIZE * 0.5).max(0.0), 0.0)
                    .size(BASE_MARKER_SIZE, BASE_MARKER_SIZE)
                    .radius(BASE_MARKER_SIZE * 0.5)
                    .opacity(0.0)
                    .fill(t.base.card)
                    .border(1.5, color),
            );
        }

        let branch = track.branch.clone();
        let active = state.replay.primary() == Some(branch.as_str());
        let handle = el()
            .key(format!("replay-handle-{branch}"))
            .size(HANDLE_SIZE, HANDLE_SIZE)
            .radius(HANDLE_SIZE * 0.5)
            .fill(if active { color } else { t.surface_raised })
            .border(2.0, if active { t.canvas } else { color })
            .cursor(rune::Cursor::Pointer)
            .on_drag(move |s: &mut AppState, drag: &mut Drag, tx: &mut Tx| {
                handle_drag(s, drag, &branch, tx);
            });

        if pinned_worktree_focus {
            layer = layer.child(
                handle.absolute(
                    (x - HANDLE_SIZE * 0.5).max(0.0),
                    WORKTREE_ROW_H * 0.5 - HANDLE_SIZE * 0.5,
                ),
            );
        } else if let Some(index) = revision_index(state, &track.focus, jj) {
            let local_center = marker_center_local(index, scroll_y);
            let (top, opacity) = clamp_marker_top(local_center, HANDLE_SIZE, viewport_h);
            scroll_layer = scroll_layer.child(
                handle
                    .absolute((x - HANDLE_SIZE * 0.5).max(0.0), top)
                    .opacity(opacity),
            );
        } else {
            scroll_layer = scroll_layer.child(
                handle
                    .absolute((x - HANDLE_SIZE * 0.5).max(0.0), 0.0)
                    .opacity(0.0),
            );
        }
    }

    layer.child(scroll_layer)
}

/// The non-modal history overlay mounted in the left overlay slot.
pub fn history_overlay(state: &AppState, t: &Theme) -> El {
    let jj = is_jj(state);
    let mut overlay = col()
        .key("history-overlay")
        .w_full()
        .h_full()
        .min_h(0.0)
        .padding(8.0)
        .gap(6.0)
        .fill(t.base.card)
        .border(1.0, t.border);

    let mut header = row()
        .key("history-overlay-header")
        .w_full()
        .min_h(28.0)
        .items_center()
        .gap(6.0)
        .child(
            text("History")
                .font(type_::SECTION)
                .color(t.base.text)
                .grow(1.0)
                .min_w(0.0),
        );
    if state.replay_base_overridden() {
        header = header.child(
            toolbar_button("reset base", t)
                .key("history-reset-base")
                .on_press(|s: &mut AppState| s.reset_replay_base()),
        );
    }
    header = header.child(
        toolbar_button("✕", t)
            .key("history-close")
            .on_press(|s: &mut AppState| {
                s.panels.history_overlay_open = false;
            }),
    );
    overlay = overlay.child(header);

    if state.on_revision_basis() {
        overlay = overlay.child(
            row()
                .w_full()
                .min_h(20.0)
                .items_center()
                .gap(8.0)
                .child(
                    text("read-only")
                        .key("history-readonly")
                        .font(type_::MONO_CAPTION)
                        .color(t.warn),
                )
                .child(
                    text("working tree")
                        .key("history-return-working-tree")
                        .font(type_::MONO_CAPTION)
                        .color(t.accent)
                        .cursor(rune::Cursor::Pointer)
                        .on_press(|s: &mut AppState, _tx: &mut Tx| {
                            s.return_to_working_tree();
                        }),
                ),
        );
    }
    overlay = overlay.child(el().w_full().h(1.0).fill(t.border));

    if let HistoryListing::Failed(error) = state.history.listing() {
        overlay = overlay.child(
            text(error.clone())
                .key("history-overlay-note")
                .font(type_::MONO_CAPTION)
                .color(t.danger)
                .w_full()
                .truncate()
                .min_w(0.0),
        );
    }

    let lane_count = state.history_graph.lane_count.max(1);
    let count = state.history_entries.len();
    let theme_for_rows = t.clone();

    let rows = col()
        .key("vcs-rows")
        .w_full()
        .min_h(0.0)
        .gap(0.0)
        .growth(rune::GrowthSpec::default())
        .virtual_overscan(0.0, 0.0)
        .virtual_rows(
            count,
            ROW_H,
            |s: &AppState, index| {
                Cow::Borrowed(
                    s.history_row_keys
                        .get(index)
                        .map(String::as_str)
                        .unwrap_or("vcs-row-"),
                )
            },
            move |s: &AppState, index| {
                commit_row(s, index, lane_count, jj, &theme_for_rows)
            },
        );

    let scroll = col()
        .key("vcs-scroll")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec::default())
        .on_scroll_offset_state(|s: &mut AppState, pos: rune::ScrollPos, tx: &mut Tx| {
            let y = pos.offset[1];
            let viewport_h = pos.viewport[1];
            if (s.history_scroll_y - y).abs() > 0.01
                || (s.history_scroll_viewport_h - viewport_h).abs() > 0.01
            {
                s.history_scroll_y = y;
                s.history_scroll_viewport_h = viewport_h;
            } else {
                tx.live_only();
            }
        })
        .child(rows);

    let mut body = col()
        .key("vcs-graph")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .gap(0.0);
    if !jj {
        body = body.child(worktree_row(state, lane_count, t));
    }
    body = body
        .child(scroll)
        .child(replay_layer(state, t));

    overlay.child(body)
}
