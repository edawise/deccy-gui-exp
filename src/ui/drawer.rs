//! Bottom drawer: an always-visible tab header plus (when open) an overlay
//! panel that floats over the lower graph without resizing the canvas.

use rune::tok::type_;
use rune::{col, el, row, text, El, Phase, ScrollSpec};

use crate::app_state::{AppState, DrawerTab};

use super::theme::{Theme, DRAWER_HEADER_H, MAX_DRAWER_H, MIN_DRAWER_H};
use super::widgets::{compact_button, quiet_note, tab_button, tooltip, ButtonVariant};

/// The always-present drawer header row: Terminal/Outputs/Agent tabs, optional
/// running notice, and the single open/close arrow in the same line.
pub fn drawer_header(state: &AppState, t: &Theme) -> El {
    let open = state.panels.drawer_open;
    let mut header = row()
        .key("drawer-header")
        .w_full()
        .h(DRAWER_HEADER_H)
        .min_h(DRAWER_HEADER_H)
        .px(8.0)
        .items_center()
        .gap(4.0)
        .fill(t.surface)
        .child(
            row()
                .key("drawer-tabs")
                .role("tablist")
                .label("drawer tabs")
                .items_center()
                .gap(4.0)
                .children(DrawerTab::ALL.into_iter().map(|tab| {
                    let active = state.panels.drawer_tab == tab;
                    tab_button(tab.label(), active, t)
                        .key(format!("drawer-tab-{}", tab.label()))
                        .on_press(move |s: &mut AppState, tx: &mut rune::Tx| {
                            s.panels.drawer_tab = tab;
                            s.panels.drawer_open = true;
                            if tab == DrawerTab::Terminal {
                                super::terminal_view::open(s, tx);
                            }
                        })
                })),
        )
        .child(el().grow(1.0));

    if let Some(running) = &state.running {
        header = header.child(
            text(format!("running {running}"))
                .font(type_::MONO_CAPTION)
                .color(t.warn),
        );
    }

    header.child(tooltip(
        compact_button(
            if open { "▾" } else { "▴" },
            ButtonVariant::Ghost,
            t,
        )
        .key("drawer-toggle")
        .label(if open {
            "close drawer"
        } else {
            "open drawer"
        })
        .on_press(|s: &mut AppState| {
            s.panels.drawer_open = !s.panels.drawer_open;
            if s.panels.drawer_open && s.panels.drawer_tab == DrawerTab::Terminal {
                super::terminal_view::ensure_session(s);
            }
        }),
        if open { "close drawer" } else { "open drawer" },
        t,
    ))
}

/// The open drawer panel, pinned to the bottom of the workspace so opening it
/// overlays the graph instead of shrinking/re-fitting it. `None` while closed
/// (which also keeps the resize grip out of the closed shell).
pub fn drawer_panel(state: &AppState, t: &Theme) -> Option<El> {
    if !state.panels.drawer_open {
        return None;
    }

    // A 5 pt grip on the drawer's top edge; `drag_start` remembers the height
    // at press so `d.dy` (total travel) is applied exactly once.
    let grip = el()
        .key("drawer-grip")
        .w_full()
        .h(5.0)
        .cursor(rune::Cursor::ResizeNs)
        .fill(t.border)
        .on_drag(|s: &mut AppState, d, _| match d.phase {
            Phase::Down => s.panels.drag_start = Some(s.panels.drawer_height),
            Phase::Move => {
                if let Some(start) = s.panels.drag_start {
                    s.panels.drawer_height = (start - d.dy).clamp(MIN_DRAWER_H, MAX_DRAWER_H);
                }
            }
            Phase::Up => s.panels.drag_start = None,
        });

    let body = col()
        .w_full()
        .h(state.panels.drawer_height)
        .min_h(0.0)
        .padding(8.0)
        .fill(t.base.card)
        .child(match state.panels.drawer_tab {
            DrawerTab::Terminal => terminal_tab(state, t),
            DrawerTab::Outputs => outputs_tab(state, t),
            DrawerTab::Agent => agent_tab(state, t),
        });

    Some(
        col()
            .key("drawer-panel")
            .pin(Some(0.0), None, Some(0.0), Some(0.0))
            .w_full()
            .h(state.panels.drawer_height + 5.0)
            .min_h(0.0)
            .fill(t.base.card)
            .border(1.0, t.border)
            .child(grip)
            .child(body),
    )
}

fn terminal_tab(state: &AppState, t: &Theme) -> El {
    super::terminal_view::terminal_tab(state, t)
}

fn outputs_tab(state: &AppState, t: &Theme) -> El {
    if state.runs.is_empty() {
        return col()
            .w_full()
            .h_full()
            .gap(4.0)
            .padding(6.0)
            .radius(5.0)
            .fill(t.canvas)
            .child(quiet_note("no output yet", t.base.text_secondary, t));
    }
    let mut log = col()
        .w_full()
        .h_full()
        .gap(8.0)
        .scroll(ScrollSpec { stick_bottom: true });
    for run in &state.runs {
        log = log.child(
            col()
                .w_full()
                .gap(2.0)
                .padding(6.0)
                .radius(5.0)
                .fill(t.canvas)
                .child(
                    text(run.header())
                        .font(type_::LABEL)
                        .color(if run.failed() { t.danger } else { t.ok }),
                )
                .child(
                    text(run.body())
                        .font(type_::BODY.mono())
                        .color(t.base.text)
                        .w_full(),
                ),
        );
    }
    log
}

fn agent_tab(state: &AppState, t: &Theme) -> El {
    super::agent_view::agent_tab(state, t)
}
