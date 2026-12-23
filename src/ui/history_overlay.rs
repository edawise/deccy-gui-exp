//! The Stage 2 history overlay shell.
//!
//! It occupies the shared left overlay slot over the graph canvas. Stage 4B
//! replaces the placeholder body with the shared VCS revision graph, branch
//! heads and replay sliders; the shell only owns the History title, close
//! control and non-modal overlay frame.

use rune::tok::type_;
use rune::{col, el, row, text, El};

use crate::app_state::AppState;
use crate::history_view::HistoryListing;

use super::theme::Theme;
use super::widgets::toolbar_button;

/// The non-modal history overlay shell mounted in the left overlay slot.
pub fn history_overlay(state: &AppState, t: &Theme) -> El {
    let note = match state.history.listing() {
        HistoryListing::Loading => "listing revisions…".to_string(),
        HistoryListing::Failed(error) => error.clone(),
        HistoryListing::Ready(rows) if rows.is_empty() => "no revisions".to_string(),
        _ => "revision graph".to_string(),
    };
    col()
        .key("history-overlay")
        .w_full()
        .h_full()
        .min_h(0.0)
        .padding(8.0)
        .gap(6.0)
        .fill(t.base.card)
        .border(1.0, t.border)
        .child(
            row()
                .key("history-overlay-header")
                .w_full()
                .items_center()
                .gap(6.0)
                .child(
                    text("History")
                        .font(type_::SECTION)
                        .color(t.base.text)
                        .grow(1.0),
                )
                .child(
                    toolbar_button("✕", t)
                        .key("history-close")
                        .on_press(|s: &mut AppState| {
                            s.panels.history_overlay_open = false;
                        }),
                ),
        )
        .child(el().w_full().h(1.0).fill(t.border))
        .child(
            text(note)
                .key("history-overlay-note")
                .font(type_::MONO_CAPTION)
                .color(t.base.text_secondary)
                .w_full(),
        )
}
